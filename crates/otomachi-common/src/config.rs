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
use crate::error::OtomachiError;

/// Comment block written at the top of every saved file.
const FILE_HEADER: &str = "# OtomachiClips engine configuration.\n\
# Written by otomachi-engine when settings change over IPC; comments are not kept.\n\n";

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

/// Output video resolution (applied by the encoder pipeline; Block 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum OutputResolution {
    /// Same size as the capture source.
    #[default]
    #[serde(rename = "native")]
    Native,
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "720p")]
    P720,
}

impl OutputResolution {
    /// Wire/TOML name: `native`, `1080p` or `720p`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::P1080 => "1080p",
            Self::P720 => "720p",
        }
    }

    /// Inverse of [`Self::as_str`] (exact, lower-case).
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "native" => Some(Self::Native),
            "1080p" => Some(Self::P1080),
            "720p" => Some(Self::P720),
            _ => None,
        }
    }
}

/// Valid values of `quality_preset`.
pub const QUALITY_PRESETS: [&str; 4] = ["rendimiento", "equilibrado", "alta", "personalizado"];

/// Highest target bitrate accepted by the engine (100 Mbps, the UI's maximum).
pub const MAX_BITRATE_KBPS: u32 = 100_000;

/// `(fps, bitrate_kbps)` applied when a preset is chosen. `personalizado`
/// (and anything unknown) has none: fps and bitrate stay manual.
pub fn preset_params(preset: &str) -> Option<(u32, u32)> {
    match preset {
        "rendimiento" => Some((30, 8_000)),
        "equilibrado" => Some((60, 16_000)),
        "alta" => Some((60, 30_000)),
        _ => None,
    }
}

/// Maps a preset name to its canonical value. Case-insensitive; also accepts
/// the pre-ADR-022 English labels (`Balanced`, ...) found in old config files.
pub fn normalize_quality_preset(name: &str) -> Option<&'static str> {
    match name.trim().to_lowercase().as_str() {
        "rendimiento" | "efficiency" | "performance" => Some("rendimiento"),
        "equilibrado" | "balanced" => Some("equilibrado"),
        "alta" | "highquality" | "high" => Some("alta"),
        "personalizado" | "custom" => Some("personalizado"),
        _ => None,
    }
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
    /// Quality preset: one of [`QUALITY_PRESETS`]. Choosing a preset sets fps and bitrate.
    pub quality_preset: String,
    /// Hotkey to save replay (Ctrl+Shift+F9 default).
    pub hotkey_save: String,
    /// Capture source spec (`monitor:N`, `auto` or `process:<exe>`; older files may
    /// hold `window:HWND`), used at startup when no `--source` is given. Dynamic
    /// specs are re-resolved on every (re)start; a pid is never stored.
    pub capture_source_id: String,
    /// System audio (loopback) capture. Old files call it `audio_enabled`.
    #[serde(alias = "audio_enabled")]
    pub system_audio_enabled: bool,
    /// Microphone capture (mixed into the clip audio by Block 2).
    pub mic_enabled: bool,
    /// Capture endpoint id of the microphone; `None` = default device.
    pub mic_device_id: Option<String>,
    /// Output video resolution.
    pub output_resolution: OutputResolution,
    /// Instant Replay on/off. The engine starts capturing at launch iff true.
    pub replay_enabled: bool,
    /// Allow the CPU H.264 encoder when no hardware encoder works (ADR-017).
    /// Off by default: the engine fails loudly instead of silently using the CPU.
    pub allow_software_encoder: bool,
    /// Video codec of the recorded stream (ADR-021). HEVC/AV1 need a hardware
    /// encoder; the engine rejects them otherwise.
    pub video_codec: Codec,
    /// Selected encoder: `"auto"` or an `EncoderId` (`nvenc:h264:<luid>`,
    /// `software:h264`). Old files lack it and mean `"auto"`.
    pub video_encoder: String,
    /// Clip output directory. `None` means the default
    /// (`%USERPROFILE%\Videos\OtomachiClips`). `--output-dir` overrides it per session.
    pub output_dir: Option<PathBuf>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            replay_duration_seconds: 60,
            replay_mode: ReplayMode::Auto,
            encoding_resolution: "1920x1080".to_string(),
            target_fps: 60,
            target_bitrate_kbps: 16000, // ~16 Mbps for 1080p60
            quality_preset: "equilibrado".to_string(),
            hotkey_save: "Ctrl+Shift+F9".to_string(),
            capture_source_id: "monitor:0".to_string(),
            system_audio_enabled: true,
            mic_enabled: false,
            mic_device_id: None,
            output_resolution: OutputResolution::Native,
            replay_enabled: true,
            allow_software_encoder: false,
            video_codec: Codec::H264,
            video_encoder: "auto".to_string(),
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
        if !(1000..=MAX_BITRATE_KBPS).contains(&self.target_bitrate_kbps) {
            return Err(ConfigError::InvalidBitrate(self.target_bitrate_kbps));
        }
        if self.capture_source_id.trim().is_empty() {
            return Err(ConfigError::EmptyCaptureSource);
        }
        if !QUALITY_PRESETS.contains(&self.quality_preset.as_str()) {
            return Err(ConfigError::InvalidField {
                field: "quality_preset",
                reason: format!("unknown preset \"{}\"", self.quality_preset),
            });
        }
        if self.video_encoder != "auto" && crate::EncoderId::parse(&self.video_encoder).is_none() {
            return Err(ConfigError::InvalidField {
                field: "video_encoder",
                reason: format!("unknown encoder id \"{}\"", self.video_encoder),
            });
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
    pub fn load_or_default(path: &Path) -> Result<(Self, LoadOutcome), OtomachiError> {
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
    pub fn save(&self, path: &Path) -> Result<(), OtomachiError> {
        self.validate()?;
        let body = toml::to_string_pretty(self)
            .map_err(|err| OtomachiError::Storage(format!("failed to serialize config: {err}")))?;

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
        let mut config: Self = toml::from_str(text).map_err(|err| err.to_string())?;
        // Old files hold English labels ("Balanced"); unknown ones become manual.
        config.quality_preset = normalize_quality_preset(&config.quality_preset)
            .unwrap_or("personalizado")
            .to_string();
        // Replays are at most one minute; older files may hold longer ones.
        config.replay_duration_seconds = config.replay_duration_seconds.min(60);
        // Old files may exceed the current bitrate cap; keep them loadable.
        config.target_bitrate_kbps = config.target_bitrate_kbps.min(MAX_BITRATE_KBPS);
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

fn io_error(action: &str, path: &Path, err: &std::io::Error) -> OtomachiError {
    OtomachiError::Storage(format!("{action} {}: {err}", path.display()))
}

/// Configuration validation errors.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("replay duration must be between 5 and 600 seconds, got {0}")]
    ReplayDurationOutOfRange(u32),
    #[error("FPS must be between 1 and 240, got {0}")]
    InvalidFps(u32),
    #[error("bitrate must be between 1000 and 100000 kbps, got {0}")]
    InvalidBitrate(u32),
    #[error("capture source id must not be empty")]
    EmptyCaptureSource,
    /// A runtime settings change was rejected; `field` is the `SettingsPatch` field.
    #[error("{field}: {reason}")]
    InvalidField { field: &'static str, reason: String },
    #[error("Atajo en uso por otra aplicación")]
    HotkeyInUse,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> EngineConfig {
        EngineConfig {
            replay_duration_seconds: 45,
            target_fps: 120,
            target_bitrate_kbps: 25_000,
            capture_source_id: "window:131350".to_string(),
            system_audio_enabled: false,
            mic_enabled: true,
            mic_device_id: Some("{0.0.1.00000000}.mic".to_string()),
            output_resolution: OutputResolution::P720,
            replay_enabled: false,
            quality_preset: "alta".to_string(),
            allow_software_encoder: true,
            video_codec: Codec::Hevc,
            video_encoder: "nvenc:hevc:00000000000000ab".to_string(),
            output_dir: Some(PathBuf::from(r"D:\Clips")),
            ..EngineConfig::default()
        }
    }

    #[test]
    fn source_spec_roundtrips_as_plain_string() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        // New dynamic specs plus the values older versions wrote.
        for spec in ["auto", "process:My Game.exe", "monitor:1", "window:131350"] {
            let config = EngineConfig {
                capture_source_id: spec.to_string(),
                ..EngineConfig::default()
            };
            config.save(&path).unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains(&format!("capture_source_id = \"{spec}\"")));
            let (loaded, _) = EngineConfig::load_or_default(&path).unwrap();
            assert_eq!(loaded.capture_source_id, spec);
        }
    }

    #[test]
    fn toml_roundtrip_keeps_every_persisted_field() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        sample().save(&path).unwrap();

        let (loaded, outcome) = EngineConfig::load_or_default(&path).unwrap();
        assert_eq!(outcome, LoadOutcome::Loaded);
        assert_eq!(loaded.replay_duration_seconds, 45);
        assert_eq!(loaded.replay_mode, ReplayMode::Auto);
        assert_eq!(loaded.target_fps, 120);
        assert_eq!(loaded.target_bitrate_kbps, 25_000);
        assert_eq!(loaded.quality_preset, "alta");
        assert_eq!(loaded.hotkey_save, "Ctrl+Shift+F9");
        assert_eq!(loaded.capture_source_id, "window:131350");
        assert!(!loaded.system_audio_enabled);
        assert!(loaded.mic_enabled);
        assert_eq!(
            loaded.mic_device_id.as_deref(),
            Some("{0.0.1.00000000}.mic")
        );
        assert_eq!(loaded.output_resolution, OutputResolution::P720);
        assert!(!loaded.replay_enabled);
        assert!(loaded.allow_software_encoder);
        assert_eq!(loaded.video_codec, Codec::Hevc);
        assert_eq!(loaded.video_encoder, "nvenc:hevc:00000000000000ab");
        assert_eq!(loaded.output_dir, Some(PathBuf::from(r"D:\Clips")));
    }

    #[test]
    fn saved_file_is_readable_toml_with_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        EngineConfig::default().save(&path).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# OtomachiClips engine configuration."));
        assert!(text.contains("target_fps = 60"));
        assert!(text.contains("capture_source_id = \"monitor:0\""));
        // Unset optional path is omitted rather than written as an empty value.
        assert!(!text.contains("output_dir"));
        assert!(toml::from_str::<toml::Table>(&text).is_ok());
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
        assert!(config.system_audio_enabled);
        assert!(!config.mic_enabled);
        assert_eq!(config.mic_device_id, None);
        assert_eq!(config.output_resolution, OutputResolution::Native);
        assert!(config.replay_enabled);
        assert_eq!(config.quality_preset, "equilibrado");
        assert!(!config.allow_software_encoder);
        assert_eq!(config.video_codec, Codec::H264, "old files keep H.264");
        assert_eq!(config.video_encoder, "auto", "old files mean auto");
        assert_eq!(config.output_dir, None);
        // The file is not rewritten on load.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "target_fps = 30\n");
    }

    #[test]
    fn old_file_with_audio_enabled_and_english_preset_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "audio_enabled = false\nquality_preset = \"Balanced\"\n",
        )
        .unwrap();
        let (config, outcome) = EngineConfig::load_or_default(&path).unwrap();
        assert_eq!(outcome, LoadOutcome::Loaded);
        assert!(!config.system_audio_enabled);
        assert_eq!(config.quality_preset, "equilibrado");

        // An unknown label is kept as a manual setup instead of dropping the file.
        std::fs::write(&path, "quality_preset = \"Ultra\"\n").unwrap();
        let (config, outcome) = EngineConfig::load_or_default(&path).unwrap();
        assert_eq!(outcome, LoadOutcome::Loaded);
        assert_eq!(config.quality_preset, "personalizado");
    }

    #[test]
    fn replay_longer_than_a_minute_is_clamped_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "replay_duration_seconds = 300
",
        )
        .unwrap();
        let (config, outcome) = EngineConfig::load_or_default(&path).unwrap();
        assert_eq!(outcome, LoadOutcome::Loaded);
        assert_eq!(config.replay_duration_seconds, 60);
    }

    #[test]
    fn bitrate_over_the_cap_is_clamped_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "target_bitrate_kbps = 250000\n").unwrap();

        let (mut config, outcome) = EngineConfig::load_or_default(&path).unwrap();
        assert_eq!(outcome, LoadOutcome::Loaded);
        assert_eq!(config.target_bitrate_kbps, MAX_BITRATE_KBPS);

        config.target_bitrate_kbps = MAX_BITRATE_KBPS + 1;
        assert!(matches!(
            config.validate(),
            Err(ConfigError::InvalidBitrate(100_001))
        ));
    }

    #[test]
    fn preset_mapping_is_pure_and_personalizado_has_none() {
        assert_eq!(preset_params("rendimiento"), Some((30, 8_000)));
        assert_eq!(preset_params("equilibrado"), Some((60, 16_000)));
        assert_eq!(preset_params("alta"), Some((60, 30_000)));
        assert_eq!(preset_params("personalizado"), None);
        assert_eq!(preset_params("nope"), None);
        for p in QUALITY_PRESETS {
            assert_eq!(normalize_quality_preset(p), Some(p));
        }
        assert_eq!(normalize_quality_preset(" ALTA "), Some("alta"));
        assert_eq!(normalize_quality_preset("x"), None);
    }

    #[test]
    fn output_resolution_names_roundtrip() {
        for r in [
            OutputResolution::Native,
            OutputResolution::P1080,
            OutputResolution::P720,
        ] {
            assert_eq!(OutputResolution::parse(r.as_str()), Some(r));
        }
        assert_eq!(OutputResolution::parse("4k"), None);
        let text = toml::to_string_pretty(&EngineConfig::default()).unwrap();
        assert!(text.contains("output_resolution = \"native\""));
    }

    #[test]
    fn invalid_preset_fails_validation() {
        let mut config = EngineConfig::default();
        config.quality_preset = "turbo".to_string();
        assert!(config.validate().is_err());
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
            .join("OtomachiClips")
            .join("config.toml");
        EngineConfig::default().save(&path).unwrap();
        assert!(path.exists());
    }
}
