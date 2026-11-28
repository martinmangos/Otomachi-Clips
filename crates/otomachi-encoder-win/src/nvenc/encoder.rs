//! Synchronous NVENC encoder over NV12 D3D11 textures (ADR-030, phases 1 and 2).

use std::ffi::c_void;
use std::sync::Arc;
use std::time::Duration;

use otomachi_common::{Codec, OtomachiError};
use otomachi_encoder::EncodedPacket;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::core::Interface;

use super::api::{Api, Session, codec_guid, nv};
use super::sys;
use crate::gpu::{GpuConverter, SYNC_POOL_SIZE};

/// What the encoder needs to open a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NvencConfig {
    /// Output width in pixels (even).
    pub width: u32,
    /// Output height in pixels (even).
    pub height: u32,
    pub fps: u32,
    /// CBR target in kbit/s.
    pub bitrate_kbps: u32,
    /// Keyframe interval in frames (also the IDR period).
    pub gop_frames: u32,
    pub codec: Codec,
    /// NVENC preset `P1`..`P7` (clamped).
    pub preset: u8,
}

/// A registered NV12 texture (kept alive so its pointer stays unique).
struct Registered {
    texture: ID3D11Texture2D,
    handle: sys::NV_ENC_REGISTERED_PTR,
}

pub struct NvencEncoder {
    // Declared first so the session outlives nothing: `Drop` frees the
    // resources, then the fields (session, converter) drop.
    session: Session,
    cfg: NvencConfig,
    bitstream: sys::NV_ENC_OUTPUT_PTR,
    registered: Vec<Registered>,
    codec_config: Vec<u8>,
    frame_idx: u32,
    force_idr: bool,
    /// BGRA to NV12 on the same device (BT.709 limited, crop, scale).
    pub(crate) gpu: GpuConverter,
    _device: ID3D11Device,
}

// SAFETY: the session handle, bitstream buffer and registered resources are
// used from one thread at a time (`&mut self`); the D3D11 device is created
// with multithread protection by the capture side.
unsafe impl Send for NvencEncoder {}

impl NvencEncoder {
    /// Opens a session on `device`, initializes the encoder and reads the
    /// sequence headers. `device` must be on the NVIDIA adapter.
    ///
    /// # Errors
    /// `Unsupported` for a codec the adapter lacks; `Encoding` for any NVENC or
    /// D3D11 failure (the caller falls back to Media Foundation).
    pub fn new(
        api: &Arc<Api>,
        cfg: NvencConfig,
        device: &ID3D11Device,
    ) -> Result<Self, OtomachiError> {
        if cfg.width == 0 || cfg.height == 0 || cfg.width % 2 != 0 || cfg.height % 2 != 0 {
            return Err(OtomachiError::Encoding(format!(
                "dimensions must be non-zero and even, got {}x{}",
                cfg.width, cfg.height
            )));
        }
        if cfg.fps == 0 || cfg.gop_frames == 0 {
            return Err(OtomachiError::Encoding(
                "fps and GOP must be non-zero".into(),
            ));
        }
        if cfg.codec == Codec::Av1 {
            return Err(OtomachiError::Unsupported("NVENC AV1 not wired yet".into()));
        }
        let gpu = GpuConverter::new(device, cfg.width, cfg.height, SYNC_POOL_SIZE)?;
        let session = api.open_session(device)?;
        let h = session.h;
        let codec = codec_guid(cfg.codec);
        let preset_guid = sys::NV_ENC_PRESET_P_GUIDS[usize::from(cfg.preset.clamp(1, 7)) - 1];
        let tuning = sys::NV_ENC_TUNING_INFO_HIGH_QUALITY;

        // SAFETY: all-zero is valid for these plain C structs; every call below
        // gets a valid session and parameter blocks that outlive it.
        let (codec_config, bitstream) = unsafe {
            let mut preset: sys::NV_ENC_PRESET_CONFIG = std::mem::zeroed();
            preset.version = sys::NV_ENC_PRESET_CONFIG_VER;
            preset.presetCfg.version = sys::NV_ENC_CONFIG_VER;
            session.check(
                "nvEncGetEncodePresetConfigEx",
                nv!(
                    api,
                    nvEncGetEncodePresetConfigEx(h, codec, preset_guid, tuning, &raw mut preset)
                ),
            )?;
            let enc_cfg = &mut preset.presetCfg;
            Self::tune(enc_cfg, &cfg);

            let mut init: sys::NV_ENC_INITIALIZE_PARAMS = std::mem::zeroed();
            init.version = sys::NV_ENC_INITIALIZE_PARAMS_VER;
            init.encodeGUID = codec;
            init.presetGUID = preset_guid;
            init.encodeWidth = cfg.width;
            init.encodeHeight = cfg.height;
            init.darWidth = cfg.width;
            init.darHeight = cfg.height;
            init.frameRateNum = cfg.fps;
            init.frameRateDen = 1;
            init.enablePTD = 1;
            init.encodeConfig = enc_cfg;
            init.maxEncodeWidth = cfg.width;
            init.maxEncodeHeight = cfg.height;
            init.tuningInfo = tuning;
            init.bufferFormat = sys::NV_ENC_BUFFER_FORMAT_NV12;
            session.check(
                "nvEncInitializeEncoder",
                nv!(api, nvEncInitializeEncoder(h, &raw mut init)),
            )?;

            let mut bs: sys::NV_ENC_CREATE_BITSTREAM_BUFFER = std::mem::zeroed();
            bs.version = sys::NV_ENC_CREATE_BITSTREAM_BUFFER_VER;
            session.check(
                "nvEncCreateBitstreamBuffer",
                nv!(api, nvEncCreateBitstreamBuffer(h, &raw mut bs)),
            )?;

            let mut buf = vec![0u8; 1024];
            let mut used = 0u32;
            let mut payload: sys::NV_ENC_SEQUENCE_PARAM_PAYLOAD = std::mem::zeroed();
            payload.version = sys::NV_ENC_SEQUENCE_PARAM_PAYLOAD_VER;
            payload.inBufferSize = buf.len() as u32;
            payload.spsppsBuffer = buf.as_mut_ptr().cast();
            payload.outSPSPPSPayloadSize = &raw mut used;
            let st = nv!(api, nvEncGetSequenceParams(h, &raw mut payload));
            if st != sys::NV_ENC_SUCCESS {
                let _ = nv!(api, nvEncDestroyBitstreamBuffer(h, bs.bitstreamBuffer));
                return Err(api.error("nvEncGetSequenceParams", h, st));
            }
            buf.truncate(used as usize);
            (buf, bs.bitstreamBuffer)
        };
        Ok(Self {
            session,
            cfg,
            bitstream,
            registered: Vec::new(),
            codec_config,
            frame_idx: 0,
            force_idr: false,
            gpu,
            _device: device.clone(),
        })
    }

    /// CBR with a 1 s VBV, GOP = `gop_frames`, no B-frames, no lookahead, SPS/PPS
    /// repeated on every IDR, BT.709 limited range signalled in the VUI.
    fn tune(c: &mut sys::NV_ENC_CONFIG, cfg: &NvencConfig) {
        let bps = cfg.bitrate_kbps.saturating_mul(1000);
        c.gopLength = cfg.gop_frames;
        c.frameIntervalP = 1;
        c.rcParams.rateControlMode = sys::NV_ENC_PARAMS_RC_CBR;
        c.rcParams.averageBitRate = bps;
        c.rcParams.maxBitRate = bps;
        c.rcParams.vbvBufferSize = bps;
        c.rcParams.vbvInitialDelay = bps;
        c.rcParams.lookaheadDepth = 0;
        c.rcParams.multiPass = sys::NV_ENC_MULTI_PASS_DISABLED;
        c.rcParams.set_enableLookahead(0);
        c.rcParams.set_zeroReorderDelay(1);
        // SAFETY: the union member read matches the codec the preset was fetched for.
        unsafe {
            match cfg.codec {
                Codec::Hevc => {
                    c.profileGUID = sys::NV_ENC_HEVC_PROFILE_MAIN_GUID;
                    let h = &mut c.encodeCodecConfig.hevcConfig;
                    h.idrPeriod = cfg.gop_frames;
                    h.set_repeatSPSPPS(1);
                    h.hevcVUIParameters.videoSignalTypePresentFlag = 1;
                    h.hevcVUIParameters.videoFullRangeFlag = 0;
                    h.hevcVUIParameters.colourDescriptionPresentFlag = 1;
                    h.hevcVUIParameters.colourPrimaries = sys::NV_ENC_VUI_COLOR_PRIMARIES_BT709;
                    h.hevcVUIParameters.transferCharacteristics =
                        sys::NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;
                    h.hevcVUIParameters.colourMatrix = sys::NV_ENC_VUI_MATRIX_COEFFS_BT709;
                }
                _ => {
                    c.profileGUID = sys::NV_ENC_H264_PROFILE_HIGH_GUID;
                    let h = &mut c.encodeCodecConfig.h264Config;
                    h.idrPeriod = cfg.gop_frames;
                    h.set_repeatSPSPPS(1);
                    h.h264VUIParameters.videoSignalTypePresentFlag = 1;
                    h.h264VUIParameters.videoFullRangeFlag = 0;
                    h.h264VUIParameters.colourDescriptionPresentFlag = 1;
                    h.h264VUIParameters.colourPrimaries = sys::NV_ENC_VUI_COLOR_PRIMARIES_BT709;
                    h.h264VUIParameters.transferCharacteristics =
                        sys::NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;
                    h.h264VUIParameters.colourMatrix = sys::NV_ENC_VUI_MATRIX_COEFFS_BT709;
                }
            }
        }
    }

    /// Annex-B VPS/SPS/PPS (SPS/PPS for H.264), same contract as the MFT.
    #[must_use]
    pub fn codec_config(&self) -> &[u8] {
        &self.codec_config
    }

    /// The next frame becomes an IDR.
    pub fn request_keyframe(&mut self) {
        self.force_idr = true;
    }

    /// Always true: the input is a GPU texture.
    #[must_use]
    pub fn gpu_active(&self) -> bool {
        true
    }

    /// Converts a BGRA texture (top-left `crop_w` x `crop_h`) to NV12 on the GPU
    /// and encodes it.
    ///
    /// # Errors
    /// Any D3D11 or NVENC failure; the caller falls back to the CPU path.
    pub fn encode_gpu(
        &mut self,
        src: &ID3D11Texture2D,
        crop_w: u32,
        crop_h: u32,
        pts_ns: i64,
        duration: Duration,
    ) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let nv12 = self.gpu.convert(src, crop_w, crop_h)?;
        self.encode_nv12(&nv12, pts_ns, duration)
    }

    /// Nothing is queued inside the encoder (no B-frames, no lookahead, every
    /// call locks its own bitstream), so there is nothing to drain.
    ///
    /// # Errors
    /// Never fails; the signature matches the MFT encoder's `drain_sync`.
    #[allow(clippy::unused_self, clippy::unnecessary_wraps)]
    pub fn drain_sync(&mut self) -> Result<Vec<EncodedPacket>, OtomachiError> {
        Ok(Vec::new())
    }

    fn register(
        &mut self,
        tex: &ID3D11Texture2D,
    ) -> Result<sys::NV_ENC_REGISTERED_PTR, OtomachiError> {
        if let Some(r) = self
            .registered
            .iter()
            .find(|r| r.texture.as_raw() == tex.as_raw())
        {
            return Ok(r.handle);
        }
        let api = &self.session.api;
        // SAFETY: all-zero is valid for this plain C struct; the texture is kept
        // alive in `registered` until it is unregistered in `Drop`.
        let handle = unsafe {
            let mut r: sys::NV_ENC_REGISTER_RESOURCE = std::mem::zeroed();
            r.version = sys::NV_ENC_REGISTER_RESOURCE_VER;
            r.resourceType = sys::NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX;
            r.width = self.cfg.width;
            r.height = self.cfg.height;
            r.resourceToRegister = tex.as_raw();
            r.bufferFormat = sys::NV_ENC_BUFFER_FORMAT_NV12;
            r.bufferUsage = sys::NV_ENC_INPUT_IMAGE;
            self.session.check(
                "nvEncRegisterResource",
                nv!(api, nvEncRegisterResource(self.session.h, &raw mut r)),
            )?;
            r.registeredResource
        };
        self.registered.push(Registered {
            texture: tex.clone(),
            handle,
        });
        Ok(handle)
    }

    /// Encodes one NV12 texture (size = the configured size) and returns its packet.
    ///
    /// # Errors
    /// Any NVENC failure.
    pub fn encode_nv12(
        &mut self,
        tex: &ID3D11Texture2D,
        pts_ns: i64,
        duration: Duration,
    ) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let reg = self.register(tex)?;
        let api = Arc::clone(&self.session.api);
        let h = self.session.h;
        // SAFETY: all-zero is valid for these plain C structs; `h`, the bitstream
        // buffer and the registered resource belong to this session. The mapped
        // input is unmapped on every path before returning.
        unsafe {
            let mut map: sys::NV_ENC_MAP_INPUT_RESOURCE = std::mem::zeroed();
            map.version = sys::NV_ENC_MAP_INPUT_RESOURCE_VER;
            map.registeredResource = reg;
            self.session.check(
                "nvEncMapInputResource",
                nv!(api, nvEncMapInputResource(h, &raw mut map)),
            )?;

            let mut pic: sys::NV_ENC_PIC_PARAMS = std::mem::zeroed();
            pic.version = sys::NV_ENC_PIC_PARAMS_VER;
            pic.inputWidth = self.cfg.width;
            pic.inputHeight = self.cfg.height;
            pic.inputPitch = self.cfg.width;
            if self.force_idr {
                pic.encodePicFlags = sys::NV_ENC_PIC_FLAG_FORCEIDR as u32;
            }
            pic.frameIdx = self.frame_idx;
            pic.inputTimeStamp = pts_ns as u64;
            pic.inputDuration = duration.as_nanos() as u64;
            pic.inputBuffer = map.mappedResource;
            pic.outputBitstream = self.bitstream;
            pic.bufferFmt = map.mappedBufferFmt;
            pic.pictureStruct = sys::NV_ENC_PIC_STRUCT_FRAME;
            pic.pictureType = sys::NV_ENC_PIC_TYPE_UNKNOWN;
            let st = nv!(api, nvEncEncodePicture(h, &raw mut pic));

            let result = if st == sys::NV_ENC_SUCCESS {
                self.frame_idx = self.frame_idx.wrapping_add(1);
                self.force_idr = false;
                self.read_packet()
            } else if st == sys::NV_ENC_ERR_NEED_MORE_INPUT {
                Ok(Vec::new())
            } else {
                Err(api.error("nvEncEncodePicture", h, st))
            };
            let _ = nv!(api, nvEncUnmapInputResource(h, map.mappedResource));
            result
        }
    }

    /// Locks the bitstream buffer, copies the packet and unlocks it.
    ///
    /// # Safety
    /// A picture was just submitted with `self.bitstream` as its output.
    unsafe fn read_packet(&self) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let api = &self.session.api;
        let h = self.session.h;
        // SAFETY: per the function contract; the locked memory is read before unlock.
        unsafe {
            let mut lock: sys::NV_ENC_LOCK_BITSTREAM = std::mem::zeroed();
            lock.version = sys::NV_ENC_LOCK_BITSTREAM_VER;
            lock.outputBitstream = self.bitstream;
            self.session.check(
                "nvEncLockBitstream",
                nv!(api, nvEncLockBitstream(h, &raw mut lock)),
            )?;
            let data = std::slice::from_raw_parts(
                lock.bitstreamBufferPtr.cast::<u8>(),
                lock.bitstreamSizeInBytes as usize,
            )
            .to_vec();
            let packet = EncodedPacket {
                pts_ns: lock.outputTimeStamp as i64,
                duration: Duration::from_nanos(lock.outputDuration),
                data,
                is_keyframe: lock.pictureType == sys::NV_ENC_PIC_TYPE_IDR,
            };
            self.session.check(
                "nvEncUnlockBitstream",
                nv!(api, nvEncUnlockBitstream(h, self.bitstream)),
            )?;
            Ok(vec![packet])
        }
    }
}

impl Drop for NvencEncoder {
    fn drop(&mut self) {
        let api = &self.session.api;
        let h: *mut c_void = self.session.h;
        // Resources before the session (field drop destroys the session after this).
        // SAFETY: handles belong to this session and are released exactly once.
        unsafe {
            for r in self.registered.drain(..) {
                if let Some(f) = api.fns.nvEncUnregisterResource {
                    let _ = f(h, r.handle);
                }
            }
            if let Some(f) = api.fns.nvEncDestroyBitstreamBuffer {
                let _ = f(h, self.bitstream);
            }
        }
    }
}
