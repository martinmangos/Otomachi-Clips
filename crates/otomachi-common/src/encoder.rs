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

    /// Parses a wire name (`"h264"`, `"hevc"`, `"av1"`); anything else is `None`.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        [Codec::H264, Codec::Hevc, Codec::Av1]
            .into_iter()
            .find(|c| c.as_str() == name)
    }
}

/// Identity of one selectable encoder (OBS-style, ADR-026): `vendor:codec:luid`
/// (`nvenc:h264:0000abcd`) for hardware, `software:h264` for the CPU encoder.
/// `"auto"` is not an `EncoderId`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncoderId {
    /// `nvenc`, `amd`, `qsv`, `hw` (unknown hardware vendor) or `software`.
    pub vendor: String,
    pub codec: Codec,
    /// Adapter LUID (`HighPart << 32 | LowPart`); `None` for software.
    pub luid: Option<u64>,
}

impl EncoderId {
    /// Wire form, e.g. `nvenc:h264:0000000000012ab3`.
    #[must_use]
    pub fn format(&self) -> String {
        match self.luid {
            Some(l) => format!("{}:{}:{l:016x}", self.vendor, self.codec.as_str()),
            None => format!("{}:{}", self.vendor, self.codec.as_str()),
        }
    }

    /// Parses the wire form; `None` for `"auto"` or anything malformed.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split(':');
        let vendor = parts.next().filter(|v| !v.is_empty())?.to_string();
        let codec = Codec::parse(parts.next()?)?;
        let luid = match parts.next() {
            Some(l) => Some(u64::from_str_radix(l, 16).ok()?),
            None => None,
        };
        if parts.next().is_some() || (vendor == "software") != luid.is_none() {
            return None;
        }
        Some(Self {
            vendor,
            codec,
            luid,
        })
    }

    /// True for the CPU encoder.
    #[must_use]
    pub fn is_software(&self) -> bool {
        self.vendor == "software"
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

#[cfg(test)]
mod encoder_id_tests {
    use super::*;

    #[test]
    fn id_round_trips() {
        let id = EncoderId {
            vendor: "nvenc".into(),
            codec: Codec::Hevc,
            luid: Some(0x1_0000_00ab),
        };
        assert_eq!(id.format(), "nvenc:hevc:00000001000000ab");
        assert_eq!(EncoderId::parse(&id.format()), Some(id));
        let sw = EncoderId {
            vendor: "software".into(),
            codec: Codec::H264,
            luid: None,
        };
        assert_eq!(sw.format(), "software:h264");
        assert_eq!(EncoderId::parse("software:h264"), Some(sw));
    }

    #[test]
    fn malformed_ids_are_rejected() {
        for bad in [
            "auto",
            "",
            "nvenc",
            "nvenc:h265:1",
            "nvenc:h264",
            "software:h264:1",
            "nvenc:h264:zz",
            "nvenc:h264:1:2",
        ] {
            assert_eq!(EncoderId::parse(bad), None, "{bad}");
        }
    }
}
