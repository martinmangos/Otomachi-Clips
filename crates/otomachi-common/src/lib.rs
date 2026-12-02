//! # otomachi-common
//!
//! Shared types and state machines for the OtomachiClips engine.

pub mod adapter;
pub mod capture;
pub mod config;
pub mod encoder;
pub mod error;
pub mod metadata;
pub mod performance;
pub mod state;

pub use adapter::AdapterId;
pub use capture::{CaptureSource, FrameMeta};
pub use config::{
    AudioConfig, ConfigError, EngineConfig, GpuPreference, LoadOutcome, OutputResolution,
    QUALITY_PRESETS, ReplayMode, normalize_quality_preset, preset_params,
};
pub use encoder::{
    Codec, EncoderCapabilities, EncodingResolution, QualityPreset, RateControl, Vendor,
};
pub use error::OtomachiError;
pub use metadata::ClipMetadata;
pub use performance::{GovernorState, PerformanceGovernor};
pub use state::{EngineState, TransitionError};

#[cfg(test)]
mod tests;
