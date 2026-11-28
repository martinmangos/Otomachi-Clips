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
        output_dir: Some(PathBuf::from(r"D:\Clips")),
        ..EngineConfig::default()
    }
}

#[test]
fn source_spec_roundtrips_as_plain_string() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    // New dynamic specs plus the values older versions wrote.
    for spec in [
        "primary",
        "auto",
        "process:My Game.exe",
        "monitor:1",
        "window:131350",
    ] {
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
    assert!(text.contains("capture_source_id = \"primary\""));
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
    assert_eq!(config.capture_source_id, "primary");
    assert!(config.system_audio_enabled);
    assert!(!config.mic_enabled);
    assert_eq!(config.mic_device_id, None);
    assert_eq!(config.output_resolution, OutputResolution::Native);
    assert!(config.replay_enabled);
    assert_eq!(config.quality_preset, "equilibrado");
    assert!(!config.allow_software_encoder);
    assert_eq!(config.video_codec, Codec::H264, "old files keep H.264");
    assert_eq!(config.output_dir, None);
    // The file is not rewritten on load.
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "target_fps = 30\n");
}

#[test]
fn unknown_preset_in_the_file_becomes_manual() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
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
