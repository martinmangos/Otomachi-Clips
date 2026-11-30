//! `WinVideoEncoder`: the direct NVENC SDK path or Media Foundation, behind one
//! type for the pipeline (ADR-030, phase 3).
//!
//! Order for a GPU capture device on an NVIDIA adapter (explicit `nvenc:*` id or
//! `Auto`): NVENC SDK first, then the MFT, then whatever `MfVideoEncoder` falls
//! back to. `OTOMACHI_NVENC_SDK=0` skips the SDK.

use std::time::Duration;

use async_trait::async_trait;
use otomachi_capture::CapturedFrame;
use otomachi_common::{Codec, OtomachiError};
use otomachi_encoder::{EncodedPacket, VideoEncoder};
use tracing::{info, warn};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};

use crate::nvenc::{Api, NvencConfig, NvencEncoder};
use crate::{EncoderChoice, EncoderSettings, MfVideoEncoder, codec_label, fault, gpu_adapter};

const NVIDIA: u32 = 0x10DE;

/// NVENC preset (`P1`..`P7`) of a `quality_preset` name (ADR-030 section 4).
/// The tuning follows the preset (`nvenc::encoder::tuning_for`: P1 = `LOW_LATENCY`).
#[must_use]
pub fn nvenc_preset_for(quality_preset: &str) -> u8 {
    match quality_preset {
        "rendimiento" => 1,
        "alta" => 6,
        _ => 4,
    }
}

/// Which backend produced the stream (`backend=` in the logs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    NvencSdk,
    MediaFoundation,
}

impl Backend {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NvencSdk => "nvenc-sdk",
            Self::MediaFoundation => "mf",
        }
    }
}

pub enum WinVideoEncoder {
    Mf(Box<MfVideoEncoder>),
    Nvenc {
        enc: Box<NvencEncoder>,
        settings: EncoderSettings,
        name: String,
        adapter: String,
    },
}

fn sdk_enabled() -> bool {
    std::env::var("OTOMACHI_NVENC_SDK").map_or(true, |v| v != "0")
}

impl WinVideoEncoder {
    /// Same contract as [`MfVideoEncoder::with_choice`]; `nvenc_preset` is the
    /// SDK preset (see [`nvenc_preset_for`]).
    ///
    /// # Errors
    /// Same as [`MfVideoEncoder::with_choice`]; an SDK failure is never an
    /// error by itself (it is logged and the MFT is tried).
    pub fn with_choice(
        settings: EncoderSettings,
        prefer_hardware: bool,
        device: Option<ID3D11Device>,
        choice: EncoderChoice,
        nvenc_preset: u8,
    ) -> Result<Self, OtomachiError> {
        if let Some(dev) = &device
            && choice != EncoderChoice::Software
            && settings.codec != Codec::Av1
            && !fault::d3d_manager()
            && !fault::video_processor()
        {
            if !sdk_enabled() {
                info!("nvenc sdk disabled (OTOMACHI_NVENC_SDK=0)");
            } else if let Some(adapter) = gpu_adapter(dev).filter(|a| a.vendor == NVIDIA) {
                info!(
                    luid = format_args!("{:#x}", adapter.luid),
                    adapter = %adapter.name,
                    choice = ?choice,
                    "nvenc sdk selected on this capture adapter"
                );
                match Self::open_sdk(settings, dev, nvenc_preset, &adapter) {
                    Ok(e) => return Ok(e),
                    Err(e) => warn!(
                        reason = %e, adapter = %adapter.name,
                        "nvenc sdk unavailable; trying the Media Foundation encoder"
                    ),
                }
            }
        }
        let enc = MfVideoEncoder::with_choice(settings, prefer_hardware, device, choice)?;
        info!(backend = "mf", name = %enc.backend_name(), hardware = enc.is_hardware(), "video encoder ready");
        Ok(Self::Mf(Box::new(enc)))
    }

    fn open_sdk(
        settings: EncoderSettings,
        dev: &ID3D11Device,
        preset: u8,
        adapter: &crate::GpuAdapter,
    ) -> Result<Self, OtomachiError> {
        let api = Api::load().map_err(OtomachiError::Unsupported)?;
        let cfg = NvencConfig {
            width: settings.width,
            height: settings.height,
            fps: settings.fps,
            bitrate_kbps: settings.bitrate_kbps,
            gop_frames: settings.gop_frames,
            codec: settings.codec,
            preset,
        };
        let enc = NvencEncoder::new(&api, cfg, dev)?;
        let name = format!("NVENC SDK {}", codec_label(settings.codec));
        info!(
            backend = "nvenc-sdk",
            api = format_args!("{}.{}", api.max_version.0, api.max_version.1),
            adapter = %adapter.name,
            luid = format_args!("{:#x}", adapter.luid),
            codec = codec_label(settings.codec),
            preset = format_args!("P{preset}"),
            size = format_args!("{}x{}", settings.width, settings.height),
            fps = settings.fps,
            bitrate_kbps = settings.bitrate_kbps,
            "nvenc sdk ready"
        );
        Ok(Self::Nvenc {
            enc: Box::new(enc),
            settings,
            name,
            adapter: adapter.name.clone(),
        })
    }

    #[must_use]
    pub const fn backend(&self) -> Backend {
        match self {
            Self::Mf(_) => Backend::MediaFoundation,
            Self::Nvenc { .. } => Backend::NvencSdk,
        }
    }

    #[must_use]
    pub fn backend_name(&self) -> &str {
        match self {
            Self::Mf(e) => e.backend_name(),
            Self::Nvenc { name, .. } => name,
        }
    }

    /// GPU name when the SDK picked the adapter itself (the MFT path looks it
    /// up in the encoder list).
    #[must_use]
    pub fn adapter_name(&self) -> Option<&str> {
        match self {
            Self::Mf(_) => None,
            Self::Nvenc { adapter, .. } => Some(adapter),
        }
    }

    #[must_use]
    pub fn is_hardware(&self) -> bool {
        match self {
            Self::Mf(e) => e.is_hardware(),
            Self::Nvenc { .. } => true,
        }
    }

    #[must_use]
    pub fn gpu_active(&self) -> bool {
        match self {
            Self::Mf(e) => e.gpu_active(),
            Self::Nvenc { enc, .. } => enc.gpu_active(),
        }
    }

    #[must_use]
    pub fn settings(&self) -> EncoderSettings {
        match self {
            Self::Mf(e) => e.settings(),
            Self::Nvenc { settings, .. } => *settings,
        }
    }

    pub fn request_keyframe(&mut self) {
        match self {
            Self::Mf(e) => e.request_keyframe(),
            Self::Nvenc { enc, .. } => enc.request_keyframe(),
        }
    }

    /// # Errors
    /// Any GPU/encoder failure; the caller falls back to the CPU path.
    pub fn encode_gpu(
        &mut self,
        src: &ID3D11Texture2D,
        crop_w: u32,
        crop_h: u32,
        pts_ns: i64,
        duration: Duration,
    ) -> Result<Vec<EncodedPacket>, OtomachiError> {
        match self {
            Self::Mf(e) => e.encode_gpu(src, crop_w, crop_h, pts_ns, duration),
            Self::Nvenc { enc, .. } => {
                if fault::encode_gpu() {
                    return Err(OtomachiError::Encoding("injected: encode_gpu".into()));
                }
                enc.encode_gpu(src, crop_w, crop_h, pts_ns, duration)
            }
        }
    }

    /// # Errors
    /// `Unsupported` on the SDK path (it only takes GPU frames).
    pub fn encode_scaled_sync(
        &mut self,
        frame: &CapturedFrame,
        src_w: usize,
        src_h: usize,
    ) -> Result<Vec<EncodedPacket>, OtomachiError> {
        match self {
            Self::Mf(e) => e.encode_scaled_sync(frame, src_w, src_h),
            Self::Nvenc { .. } => Err(OtomachiError::Unsupported(
                "NVENC SDK takes GPU frames only".into(),
            )),
        }
    }

    /// Sends the NV12 frame still pending in the software readback ring, with
    /// its own timestamps. A no-op on the hardware/NVENC paths.
    ///
    /// # Errors
    /// GPU readback or Media Foundation failure.
    pub fn flush_gpu_readback(&mut self) -> Result<Vec<EncodedPacket>, OtomachiError> {
        match self {
            Self::Mf(e) => e.flush_gpu_readback(),
            Self::Nvenc { .. } => Ok(Vec::new()),
        }
    }

    /// Drops a pending software readback frame on a timeline reset (pause).
    pub fn discard_gpu_readback(&mut self) {
        if let Self::Mf(e) = self {
            e.discard_gpu_readback();
        }
    }

    /// Drops frames still in flight on a timeline reset (pause): the NVENC
    /// pipeline delay must not leak old pts into the new timeline. The MFT path
    /// reuses its readback discard.
    pub fn discard_pending(&mut self) {
        match self {
            Self::Mf(e) => e.discard_gpu_readback(),
            Self::Nvenc { enc, .. } => enc.discard_pending(),
        }
    }

    /// # Errors
    /// Encoder failure while draining.
    pub fn drain_sync(&mut self) -> Result<Vec<EncodedPacket>, OtomachiError> {
        match self {
            Self::Mf(e) => e.drain_sync(),
            Self::Nvenc { enc, .. } => enc.drain_sync(),
        }
    }
}

#[async_trait]
impl VideoEncoder for WinVideoEncoder {
    async fn encode(&mut self, frame: CapturedFrame) -> Result<Vec<EncodedPacket>, OtomachiError> {
        match self {
            Self::Mf(e) => e.encode(frame).await,
            Self::Nvenc { .. } => Err(OtomachiError::Unsupported(
                "NVENC SDK takes GPU frames only".into(),
            )),
        }
    }

    async fn drain(&mut self) -> Result<Vec<EncodedPacket>, OtomachiError> {
        self.drain_sync()
    }

    fn codec_config(&self) -> Option<&[u8]> {
        match self {
            Self::Mf(e) => VideoEncoder::codec_config(&**e),
            Self::Nvenc { enc, .. } => Some(enc.codec_config()),
        }
    }
}
