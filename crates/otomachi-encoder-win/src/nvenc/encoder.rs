//! Synchronous NVENC encoder over NV12 D3D11 textures (ADR-030).
//!
//! `enableEncodeAsync` stays 0, but up to `DEPTH` pictures are kept in flight:
//! each slot owns a bitstream buffer, so `nvEncLockBitstream` waits for the
//! oldest picture while newer ones are already submitted. Latency is `DEPTH-1`
//! frames; `OTOMACHI_NVENC_DEPTH=1` restores the original lock-per-frame mode.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::Arc;
use std::time::Duration;

use otomachi_common::{Codec, OtomachiError};
use otomachi_encoder::EncodedPacket;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::core::Interface;

use super::api::{Api, Session, codec_guid, nv};
use super::sys;
use crate::gpu::GpuConverter;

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

/// Tuning paired with a preset: P1 ("rendimiento") is the cheapest encode and
/// uses `LOW_LATENCY`; every other preset keeps `HIGH_QUALITY` (ADR-030, 2026-11-30).
#[must_use]
pub const fn tuning_for(preset: u8) -> sys::NV_ENC_TUNING_INFO {
    if preset <= 1 {
        sys::NV_ENC_TUNING_INFO_LOW_LATENCY
    } else {
        sys::NV_ENC_TUNING_INFO_HIGH_QUALITY
    }
}

/// A registered NV12 texture (kept alive so its pointer stays unique).
struct Registered {
    texture: ID3D11Texture2D,
    handle: sys::NV_ENC_REGISTERED_PTR,
}

/// One submitted picture waiting for its bitstream to be locked.
#[derive(Clone, Copy)]
struct Pending {
    bitstream: sys::NV_ENC_OUTPUT_PTR,
    mapped: sys::NV_ENC_INPUT_PTR,
    pts_ns: i64,
    duration: Duration,
    keyframe: bool,
}

pub struct NvencEncoder {
    // Declared first so the session outlives nothing: `Drop` frees the
    // resources, then the fields (session, converter) drop.
    session: Session,
    cfg: NvencConfig,
    bitstreams: Vec<sys::NV_ENC_OUTPUT_PTR>,
    registered: Vec<Registered>,
    codec_config: Vec<u8>,
    frame_idx: u32,
    force_idr: bool,
    depth: usize,
    next: usize,
    pending: VecDeque<Pending>,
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
        let depth = super::depth();
        let gpu = GpuConverter::new(device, cfg.width, cfg.height, depth)?;
        let session = api.open_session(device)?;
        let h = session.h;
        let codec = codec_guid(cfg.codec);
        let preset_guid = sys::NV_ENC_PRESET_P_GUIDS[usize::from(cfg.preset.clamp(1, 7)) - 1];
        let tuning = tuning_for(cfg.preset);

        // SAFETY: all-zero is valid for these plain C structs; every call below
        // gets a valid session and parameter blocks that outlive it.
        let (codec_config, bitstreams) = unsafe {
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

            let mut bitstreams = Vec::with_capacity(depth);
            for _ in 0..depth {
                let mut bs: sys::NV_ENC_CREATE_BITSTREAM_BUFFER = std::mem::zeroed();
                bs.version = sys::NV_ENC_CREATE_BITSTREAM_BUFFER_VER;
                if let Err(e) = session.check(
                    "nvEncCreateBitstreamBuffer",
                    nv!(api, nvEncCreateBitstreamBuffer(h, &raw mut bs)),
                ) {
                    for b in bitstreams {
                        let _ = nv!(api, nvEncDestroyBitstreamBuffer(h, b));
                    }
                    return Err(e);
                }
                bitstreams.push(bs.bitstreamBuffer);
            }

            let mut buf = vec![0u8; 1024];
            let mut used = 0u32;
            let mut payload: sys::NV_ENC_SEQUENCE_PARAM_PAYLOAD = std::mem::zeroed();
            payload.version = sys::NV_ENC_SEQUENCE_PARAM_PAYLOAD_VER;
            payload.inBufferSize = buf.len() as u32;
            payload.spsppsBuffer = buf.as_mut_ptr().cast();
            payload.outSPSPPSPayloadSize = &raw mut used;
            let st = nv!(api, nvEncGetSequenceParams(h, &raw mut payload));
            if st != sys::NV_ENC_SUCCESS {
                for b in bitstreams {
                    let _ = nv!(api, nvEncDestroyBitstreamBuffer(h, b));
                }
                return Err(api.error("nvEncGetSequenceParams", h, st));
            }
            buf.truncate(used as usize);
            (buf, bitstreams)
        };
        Ok(Self {
            session,
            cfg,
            bitstreams,
            registered: Vec::new(),
            codec_config,
            frame_idx: 0,
            force_idr: false,
            depth,
            next: 0,
            pending: VecDeque::with_capacity(depth),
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

    /// Locks every picture still in flight, oldest first. No frame is lost.
    ///
    /// # Errors
    /// Any NVENC lock/unlock failure.
    pub fn drain_sync(&mut self) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let mut out = Vec::with_capacity(self.pending.len());
        while !self.pending.is_empty() {
            // SAFETY: each pending picture owns the bitstream about to be locked.
            out.extend(unsafe { self.read_oldest() }?);
        }
        Ok(out)
    }

    /// Drops pictures still in flight without emitting them (timeline reset).
    pub fn discard_pending(&mut self) {
        let api = &self.session.api;
        let h = self.session.h;
        // SAFETY: each mapped resource belongs to a picture of this session.
        unsafe {
            for p in self.pending.drain(..) {
                if let Some(f) = api.fns.nvEncUnmapInputResource {
                    let _ = f(h, p.mapped);
                }
            }
        }
        self.next = 0;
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

    /// Encodes one NV12 texture. With DEPTH > 1 the packet of the oldest
    /// pending picture is returned instead of this one (a 2-frame delay).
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
        let slot = self.next;
        self.next = (self.next + 1) % self.depth;
        let bitstream = self.bitstreams[slot];
        let keyframe = self.force_idr;
        // SAFETY: all-zero is valid for these plain C structs; `h`, one of the
        // bitstream buffers and the registered resource belong to this session.
        // A mapped input is unmapped when its packet is emitted (or discarded),
        // not right after submission: NVENC still reads it in flight.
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
            if keyframe {
                pic.encodePicFlags = sys::NV_ENC_PIC_FLAG_FORCEIDR as u32;
            }
            pic.frameIdx = self.frame_idx;
            pic.inputTimeStamp = pts_ns as u64;
            pic.inputDuration = duration.as_nanos() as u64;
            pic.inputBuffer = map.mappedResource;
            pic.outputBitstream = bitstream;
            pic.bufferFmt = map.mappedBufferFmt;
            pic.pictureStruct = sys::NV_ENC_PIC_STRUCT_FRAME;
            pic.pictureType = sys::NV_ENC_PIC_TYPE_UNKNOWN;
            let st = nv!(api, nvEncEncodePicture(h, &raw mut pic));

            match st {
                sys::NV_ENC_SUCCESS => {
                    self.frame_idx = self.frame_idx.wrapping_add(1);
                    self.force_idr = false;
                    self.pending.push_back(Pending {
                        bitstream,
                        mapped: map.mappedResource,
                        pts_ns,
                        duration,
                        keyframe,
                    });
                    // Keep DEPTH-1 pictures in flight: lock the oldest one.
                    if self.pending.len() > self.depth - 1 {
                        self.read_oldest()
                    } else {
                        Ok(Vec::new())
                    }
                }
                sys::NV_ENC_ERR_NEED_MORE_INPUT => {
                    let _ = nv!(api, nvEncUnmapInputResource(h, map.mappedResource));
                    Ok(Vec::new())
                }
                _ => {
                    let _ = nv!(api, nvEncUnmapInputResource(h, map.mappedResource));
                    Err(api.error("nvEncEncodePicture", h, st))
                }
            }
        }
    }

    /// Locks the oldest pending bitstream, copies its packet and unlocks it.
    ///
    /// # Safety
    /// The pending picture was submitted with this bitstream as its output.
    unsafe fn read_oldest(&mut self) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let Some(pending) = self.pending.front().copied() else {
            return Ok(Vec::new());
        };
        let api = &self.session.api;
        let h = self.session.h;
        // SAFETY: per the function contract; the locked memory is read before unlock.
        unsafe {
            let mut lock: sys::NV_ENC_LOCK_BITSTREAM = std::mem::zeroed();
            lock.version = sys::NV_ENC_LOCK_BITSTREAM_VER;
            lock.outputBitstream = pending.bitstream;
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
                pts_ns: if lock.outputTimeStamp != 0 {
                    lock.outputTimeStamp as i64
                } else {
                    pending.pts_ns
                },
                duration: if lock.outputDuration != 0 {
                    Duration::from_nanos(lock.outputDuration)
                } else {
                    pending.duration
                },
                data,
                is_keyframe: pending.keyframe || lock.pictureType == sys::NV_ENC_PIC_TYPE_IDR,
            };
            self.session.check(
                "nvEncUnlockBitstream",
                nv!(api, nvEncUnlockBitstream(h, pending.bitstream)),
            )?;
            let _ = nv!(api, nvEncUnmapInputResource(h, pending.mapped));
            self.pending.pop_front();
            Ok(vec![packet])
        }
    }
}

impl Drop for NvencEncoder {
    fn drop(&mut self) {
        let _ = self.drain_sync();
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
                for b in self.bitstreams.drain(..) {
                    let _ = f(h, b);
                }
            }
        }
    }
}
