//! Encoder capability negotiation and configuration presets.

use serde::{Deserialize, Serialize};

/// Vendor identification for hardware encoders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Vendor {
    /// NVIDIA (NVENC)
    Nvenc,
    /// AMD (AMF)
    Amf,
    /// Intel (VPL / Quick Sync)
    Intel,
    /// Generic software encoder
    Software,
}

/// A video codec (ADR-021). Serialized as `"h264"`, `"hevc"`, `"av1"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    #[default]
    H264,
    Hevc,
    Av1,
}

impl Codec {
    /// Wire name, same as the serde form.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Codec::H264 => "h264",
            Codec::Hevc => "hevc",
            Codec::Av1 => "av1",
        }
    }

    /// The longest side the app encodes in this codec; a larger picture is
    /// scaled down. A format limit, not a GPU's: hardware H.264 stops at 4096,
    /// and a 4480x1440 picture was refused outright.
    #[must_use]
    pub const fn max_side(self) -> u32 {
        match self {
            Codec::H264 => 4096,
            Codec::Hevc | Codec::Av1 => 8192,
        }
    }

    /// Parses a wire name (`"h264"`, `"hevc"`, `"av1"`); anything else is `None`.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        [Codec::H264, Codec::Hevc, Codec::Av1]
            .into_iter()
            .find(|c| c.as_str() == name)
    }
}

/// Rate control mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RateControl {
    Cbr,
    Vbr,
    Qvbr,
    Cqp,
}

/// Resolution preset for encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EncodingResolution {
    P720p,
    P1080p,
    P1440p,
    P4K,
}

/// Quality preset (maps to encoder-specific settings).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum QualityPreset {
    Efficiency,
    Balanced,
    HighQuality,
    Custom,
}

/// Capabilities of a specific hardware encoder instance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncoderCapabilities {
    /// Hardware vendor.
    pub vendor: Vendor,
    /// Adapter / GPU identifier string.
    pub adapter_id: String,
    /// Driver version string.
    pub driver_version: String,
    /// Backend implementation name (e.g., "Media Foundation", "NVENC SDK").
    pub backend: String,
    /// Supported codecs.
    pub codecs: Vec<Codec>,
    /// Profile and level constraints.
    pub profile: String,
    pub level: String,
    /// Supported resolutions.
    pub resolutions: Vec<EncodingResolution>,
    /// Supported FPS values.
    pub fps_values: Vec<u32>,
    /// Pixel formats accepted by the encoder.
    pub pixel_formats: Vec<String>,
    /// Bit depth (8 or 10).
    pub bit_depth: u32,
    /// Supported rate control modes.
    pub rate_control_modes: Vec<RateControl>,
    /// Whether dynamic reconfiguration is supported.
    pub supports_reconfig: bool,
    /// Whether this is hardware-accelerated (true) or software (false).
    pub is_hardware: bool,
}

impl EncoderCapabilities {
    pub fn is_compatible(&self, resolution: EncodingResolution, fps: u32) -> bool {
        self.resolutions.contains(&resolution) && self.fps_values.iter().any(|&f| f >= fps)
    }
}
