//! Application configuration model (TOML-serializable).

use serde::{Deserialize, Serialize};

use crate::performance::PerformanceGovernor;

/// Replay buffer storage mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplayMode {
    /// Keep compressed packets in RAM under a strict budget.
    Ram,
    /// Write to temporary files on disk.
    Disk,
    /// Automatically choose based on available resources.
    Auto,
}

/// Audio source configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioConfig {
    /// System audio (loopback) enabled.
    pub system_audio: bool,
    /// Microphone enabled.
    pub microphone: bool,
    /// Audio process capture (Windows 10 1709+).
    pub process_audio: bool,
}

/// Main configuration for the engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineConfig {
    /// Replay duration in seconds (5–600).
    pub replay_duration_seconds: u32,
    /// Storage mode for the replay buffer.
    pub replay_mode: ReplayMode,
    /// Encoding resolution preset.
    pub encoding_resolution: String, // e.g., "1920x1080"
    /// Target FPS for capture.
    pub target_fps: u32,
    /// Target bitrate in kbps.
    pub target_bitrate_kbps: u32,
    /// Quality preset.
    pub quality_preset: String, // e.g., "Balanced"
    /// Hotkey to save replay (Ctrl+Shift+F9 default).
    pub hotkey_save: String,
    /// Performance governor for buffer management.
    pub performance_governor: PerformanceGovernor,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            replay_duration_seconds: 60,
            replay_mode: ReplayMode::Auto,
            encoding_resolution: "1920x1080".to_string(),
            target_fps: 60,
            target_bitrate_kbps: 16000, // ~16 Mbps for 1080p60
            quality_preset: "Balanced".to_string(),
            hotkey_save: "Ctrl+Shift+F9".to_string(),
            performance_governor: PerformanceGovernor::new(70.0, 90.0, 10.0),
        }
    }
}

impl EngineConfig {
    /// Validate configuration values. Returns errors for invalid ranges.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.replay_duration_seconds < 5 || self.replay_duration_seconds > 600 {
            return Err(ConfigError::ReplayDurationOutOfRange(
                self.replay_duration_seconds,
            ));
        }
        if self.target_fps == 0 || self.target_fps > 240 {
            return Err(ConfigError::InvalidFps(self.target_fps));
        }
        if self.target_bitrate_kbps < 1000 {
            return Err(ConfigError::BitrateTooLow(self.target_bitrate_kbps));
        }
        Ok(())
    }
}

/// Configuration validation errors.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("replay duration must be between 5 and 600 seconds, got {0}")]
    ReplayDurationOutOfRange(u32),
    #[error("FPS must be between 1 and 240, got {0}")]
    InvalidFps(u32),
    #[error("bitrate must be at least 1000 kbps, got {0}")]
    BitrateTooLow(u32),
}
