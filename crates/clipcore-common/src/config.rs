//! Application configuration model (TOML-serializable).
//!
//! The engine reads its `config.toml` at startup ([`EngineConfig::load_or_default`])
//! and writes it back when a runtime change arrives over IPC
//! ([`EngineConfig::save`]). See ADR-014.

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::encoder::Codec;
use crate::error::ClipCoreError;
use crate::performance::PerformanceGovernor;

/// Comment block written at the top of every saved file.
const FILE_HEADER: &str = "# ClipCore engine configuration.\n\
# Written by clipcore-engine when settings change over IPC; comments are not kept.\n\n";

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
///
/// Fields missing from a file take their [`Default`] value, so files written
/// by older versions keep loading.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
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
    /// Performance governor for buffer management. Runtime state: not persisted.
    #[serde(skip, default = "default_performance_governor")]
    pub performance_governor: PerformanceGovernor,
    /// Capture source (`monitor:N` or `window:HWND`), used at startup when no
    /// `--source` is given.
    pub capture_source_id: String,
    /// Whether audio capture is enabled. Stored for the audio integration (M3);
    /// the engine does not consume it yet.
    pub audio_enabled: bool,
    /// Allow the CPU H.264 encoder when no hardware encoder works (ADR-017).
    /// Off by default: the engine fails loudly instead of silently using the CPU.
    pub allow_software_encoder: bool,
    /// Video codec of the recorded stream (ADR-021). HEVC/AV1 need a hardware
    /// encoder; the engine rejects them otherwise.
    pub video_codec: Codec,
    /// Clip output directory. `None` means the default
    /// (`%USERPROFILE%\Videos\ClipCore`). `--output-dir` overrides it per session.
    pub output_dir: Option<PathBuf>,
}

fn default_performance_governor() -> PerformanceGovernor {
    PerformanceGovernor::new(70.0, 90.0, 10.0)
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
            performance_governor: default_performance_governor(),
            capture_source_id: "monitor:0".to_string(),
            audio_enabled: true,
            allow_software_encoder: false,
            video_codec: Codec::H264,
            output_dir: None,
        }
    }
}

/// What [`EngineConfig::load_or_default`] found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadOutcome {
    /// The file was read and passed validation.
    Loaded,
    /// There is no file. Defaults are used and nothing is written.
    Missing,
    /// The file was unreadable or invalid. It was renamed to `backup` and
    /// defaults are used.
    Recovered { backup: PathBuf, reason: String },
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
        if self.capture_source_id.trim().is_empty() {
            return Err(ConfigError::EmptyCaptureSource);
        }
        Ok(())
    }

    /// Reads the configuration file at `path`.
    ///
    /// - No file: `(defaults, LoadOutcome::Missing)`; the file is not created.
    /// - Valid file: `(config, LoadOutcome::Loaded)`.
    /// - Corrupt or invalid file (bad TOML, bad UTF-8, failed
    ///   [`validate`](Self::validate)): the file is renamed to `<path>.bak`
    ///   and `(defaults, LoadOutcome::Recovered { .. })` is returned.
    ///
    /// Returns `Err` only if the file cannot be read or moved.
    pub fn load_or_default(path: &Path) -> Result<(Self, LoadOutcome), ClipCoreError> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok((Self::default(), LoadOutcome::Missing));
            }
            Err(err) => return Err(io_error("failed to read", path, &err)),
        };

        match Self::parse_valid(&bytes) {
            Ok(config) => Ok((config, LoadOutcome::Loaded)),
            Err(reason) => {
                let backup = sibling_with_suffix(path, ".bak");
                std::fs::rename(path, &backup)
                    .map_err(|err| io_error("failed to move invalid config to", &backup, &err))?;
                Ok((Self::default(), LoadOutcome::Recovered { backup, reason }))
            }
        }
    }

    /// Writes the configuration to `path` as TOML.
    ///
    /// The config is validated first. The write is atomic: the content goes to
    /// `<path>.tmp`, is flushed to disk and then renamed over `path`. On failure
    /// the previous file is left untouched and the temporary file is removed.
    pub fn save(&self, path: &Path) -> Result<(), ClipCoreError> {
        self.validate()?;
        let body = toml::to_string_pretty(self)
            .map_err(|err| ClipCoreError::Storage(format!("failed to serialize config: {err}")))?;

        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .map_err(|err| io_error("failed to create", parent, &err))?;
        }

        let tmp = sibling_with_suffix(path, ".tmp");
        let content = format!("{FILE_HEADER}{body}");
        let result = write_file_synced(&tmp, &content)
            .map_err(|err| io_error("failed to write", &tmp, &err))
            .and_then(|()| {
                std::fs::rename(&tmp, path).map_err(|err| io_error("failed to replace", path, &err))
            });
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }

    /// Parses and validates the raw file content. The error is a human-readable reason.
    fn parse_valid(bytes: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(bytes).map_err(|err| format!("not valid UTF-8: {err}"))?;
        let config: Self = toml::from_str(text).map_err(|err| err.to_string())?;
        config.validate().map_err(|err| err.to_string())?;
        Ok(config)
    }
}

/// Creates (or truncates) `path` with `content` and flushes it to disk.
fn write_file_synced(path: &Path, content: &str) -> std::io::Result<()> {
    let mut file = std::fs::File::create(path)?;
    file.write_all(content.as_bytes())?;
    file.sync_all()
}

/// `config.toml` + `.bak` -> `config.toml.bak`, in the same directory.
fn sibling_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .unwrap_or_else(|| OsStr::new("config"))
        .to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

fn io_error(action: &str, path: &Path, err: &std::io::Error) -> ClipCoreError {
    ClipCoreError::Storage(format!("{action} {}: {err}", path.display()))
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
    #[error("capture source id must not be empty")]
    EmptyCaptureSource,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> EngineConfig {
        EngineConfig {
            replay_duration_seconds: 90,
            target_fps: 120,
            target_bitrate_kbps: 25_000,
            capture_source_id: "window:131350".to_string(),
            audio_enabled: false,
            allow_software_encoder: true,
            video_codec: Codec::Hevc,
            output_dir: Some(PathBuf::from(r"D:\Clips")),
            ..EngineConfig::default()
        }
    }

    #[test]
    fn toml_roundtrip_keeps_every_persisted_field() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        sample().save(&path).unwrap();

        let (loaded, outcome) = EngineConfig::load_or_default(&path).unwrap();
        assert_eq!(outcome, LoadOutcome::Loaded);
        assert_eq!(loaded.replay_duration_seconds, 90);
        assert_eq!(loaded.replay_mode, ReplayMode::Auto);
        assert_eq!(loaded.target_fps, 120);
        assert_eq!(loaded.target_bitrate_kbps, 25_000);
        assert_eq!(loaded.quality_preset, "Balanced");
        assert_eq!(loaded.hotkey_save, "Ctrl+Shift+F9");
        assert_eq!(loaded.capture_source_id, "window:131350");
        assert!(!loaded.audio_enabled);
        assert!(loaded.allow_software_encoder);
        assert_eq!(loaded.video_codec, Codec::Hevc);
        assert_eq!(loaded.output_dir, Some(PathBuf::from(r"D:\Clips")));
    }

    #[test]
    fn saved_file_is_readable_toml_with_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        EngineConfig::default().save(&path).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# ClipCore engine configuration."));
        assert!(text.contains("target_fps = 60"));
        assert!(text.contains("capture_source_id = \"monitor:0\""));
        // Unset optional path is omitted rather than written as an empty value.
        assert!(!text.contains("output_dir"));
        assert!(toml::from_str::<toml::Table>(&text).is_ok());
    }

    #[test]
    fn governor_is_runtime_state_and_not_persisted() {
        let text = toml::to_string_pretty(&EngineConfig::default()).unwrap();
        assert!(!text.contains("performance_governor"));
        assert!(!text.contains("hysteresis"));
    }

    #[test]
    fn missing_fields_take_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "target_fps = 30\n").unwrap();

        let (config, outcome) = EngineConfig::load_or_default(&path).unwrap();
        assert_eq!(outcome, LoadOutcome::Loaded);
        assert_eq!(config.target_fps, 30);
        let defaults = EngineConfig::default();
        assert_eq!(config.target_bitrate_kbps, defaults.target_bitrate_kbps);
        assert_eq!(
            config.replay_duration_seconds,
            defaults.replay_duration_seconds
        );
        assert_eq!(config.capture_source_id, "monitor:0");
        assert!(config.audio_enabled);
        assert!(!config.allow_software_encoder);
        assert_eq!(config.video_codec, Codec::H264, "old files keep H.264");
        assert_eq!(config.output_dir, None);
        // The file is not rewritten on load.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "target_fps = 30\n");
    }

    #[test]
    fn missing_file_yields_defaults_without_creating_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");

        let (config, outcome) = EngineConfig::load_or_default(&path).unwrap();
        assert_eq!(outcome, LoadOutcome::Missing);
        assert_eq!(config.target_fps, EngineConfig::default().target_fps);
        assert!(!path.exists());
    }

    #[test]
    fn corrupt_file_is_moved_to_bak_and_defaults_are_used() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let garbage = "target_fps = [unclosed\n";
        std::fs::write(&path, garbage).unwrap();

        let (config, outcome) = EngineConfig::load_or_default(&path).unwrap();
        let backup = dir.path().join("config.toml.bak");
        match outcome {
            LoadOutcome::Recovered {
                backup: got,
                reason,
            } => {
                assert_eq!(got, backup);
                assert!(!reason.is_empty());
            }
            other => panic!("expected Recovered, got {other:?}"),
        }
        assert_eq!(config.target_fps, 60);
        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), garbage);
    }

    #[test]
    fn non_utf8_file_is_treated_as_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, [0xFF, 0xFE, 0x00, 0x41]).unwrap();

        let (_, outcome) = EngineConfig::load_or_default(&path).unwrap();
        assert!(matches!(outcome, LoadOutcome::Recovered { .. }));
        assert!(dir.path().join("config.toml.bak").exists());
    }

    #[test]
    fn invalid_value_fails_validation_and_falls_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "target_fps = 0\ntarget_bitrate_kbps = 20000\n").unwrap();

        let (config, outcome) = EngineConfig::load_or_default(&path).unwrap();
        match outcome {
            LoadOutcome::Recovered { reason, .. } => assert!(reason.contains("FPS")),
            other => panic!("expected Recovered, got {other:?}"),
        }
        // Defaults, not the partially valid values from the file.
        assert_eq!(config.target_fps, 60);
        assert_eq!(config.target_bitrate_kbps, 16_000);
        assert!(dir.path().join("config.toml.bak").exists());
    }

    #[test]
    fn empty_capture_source_is_invalid() {
        let mut config = EngineConfig::default();
        config.capture_source_id = "   ".to_string();
        assert!(matches!(
            config.validate(),
            Err(ConfigError::EmptyCaptureSource)
        ));
    }

    #[test]
    fn save_refuses_invalid_config_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut config = EngineConfig::default();
        config.target_fps = 0;

        assert!(config.save(&path).is_err());
        assert!(!path.exists());
        assert!(!dir.path().join("config.toml.tmp").exists());
    }

    #[test]
    fn save_replaces_file_atomically_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        EngineConfig::default().save(&path).unwrap();

        let mut updated = EngineConfig::default();
        updated.target_fps = 144;
        updated.save(&path).unwrap();

        assert!(!dir.path().join("config.toml.tmp").exists());
        let (loaded, _) = EngineConfig::load_or_default(&path).unwrap();
        assert_eq!(loaded.target_fps, 144);
    }

    #[test]
    fn failed_save_keeps_previous_file_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        EngineConfig::default().save(&path).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();

        // Block the temporary file: a directory cannot be created as a file.
        std::fs::create_dir(dir.path().join("config.toml.tmp")).unwrap();
        let mut updated = EngineConfig::default();
        updated.target_fps = 144;
        assert!(updated.save(&path).is_err());

        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn save_creates_missing_parent_directories() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("nested")
            .join("ClipCore")
            .join("config.toml");
        EngineConfig::default().save(&path).unwrap();
        assert!(path.exists());
    }
}
