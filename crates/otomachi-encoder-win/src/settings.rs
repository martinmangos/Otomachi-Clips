//! What to encode and which routes the encoder may use.

use std::time::Duration;

use otomachi_common::{Codec, OtomachiError};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;

use crate::ladder::RoutePreference;

/// Encoder configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderSettings {
    /// Frame width in pixels (must be even).
    pub width: u32,
    /// Frame height in pixels (must be even).
    pub height: u32,
    /// Frames per second.
    pub fps: u32,
    /// Target average bitrate in kbit/s.
    pub bitrate_kbps: u32,
    /// Keyframe interval in frames (ADR-008: `fps` = 1 s GOP).
    pub gop_frames: u32,
    /// Output codec (default H.264).
    pub codec: Codec,
}

impl EncoderSettings {
    pub(crate) fn validate(&self) -> Result<(), OtomachiError> {
        if self.width == 0 || self.height == 0 || self.width % 2 != 0 || self.height % 2 != 0 {
            return Err(OtomachiError::Encoding(format!(
                "dimensions must be non-zero and even, got {}x{}",
                self.width, self.height
            )));
        }
        if self.fps == 0 {
            return Err(OtomachiError::Encoding("fps must be > 0".into()));
        }
        Ok(())
    }

    /// Duration of one frame at `fps`.
    pub(crate) fn frame_duration(&self) -> Duration {
        Duration::from_nanos(1_000_000_000 / u64::from(self.fps.max(1)))
    }
}

/// Which encoder routes [`crate::MfVideoEncoder::open`] may try (ADR-031).
#[derive(Debug, Clone)]
pub struct EncoderOptions {
    /// The capture's D3D11 device (video support, multithread protected). Its
    /// adapter ranks the candidates; with `textures` its frames stay in VRAM.
    pub device: Option<ID3D11Device>,
    /// Whether the texture routes may be tried (needs `device`).
    pub textures: bool,
    /// Whether hardware MFTs are tried. HEVC and AV1 always use hardware.
    pub hardware: bool,
    /// Whether the Microsoft software H.264 encoder may be used as last resort
    /// (the user's `allow_software_encoder`).
    pub software: bool,
    /// What this PC's capability probe measured (ADR-033).
    pub preference: RoutePreference,
}

impl Default for EncoderOptions {
    fn default() -> Self {
        Self {
            device: None,
            textures: true,
            hardware: true,
            software: true,
            preference: RoutePreference::default(),
        }
    }
}

/// Human-readable codec name for logs, errors and reports.
pub(crate) const fn codec_label(codec: Codec) -> &'static str {
    match codec {
        Codec::H264 => "H.264",
        Codec::Hevc => "HEVC",
        Codec::Av1 => "AV1",
    }
}
