//! Settings: validation, atomic changes and persistence.

use super::*;

#[test]
pub(super) fn persist_config_saves_live_settings_only_when_path_is_set() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();

    // No path configured: nothing is written.
    service.reconfigure(50, 9_000, None).unwrap();
    service.persist_config();
    assert!(!config_path.exists());

    service.set_config_path(Some(config_path.clone()));
    service.set_source("window:desktop").unwrap();
    service.reconfigure(60, 12_000, None).unwrap();
    service.persist_config();

    let (saved, _) = EngineConfig::load_or_default(&config_path).unwrap();
    assert_eq!(saved.target_fps, 60);
    assert_eq!(saved.target_bitrate_kbps, 12_000);
    assert_eq!(saved.capture_source_id, "window:desktop");
}

#[test]
pub(super) fn rejected_source_keeps_persisted_source() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.set_source("window:desktop").unwrap();
    assert!(service.set_source("monitor:9").is_err());
    assert_eq!(service.config().capture_source_id, "window:desktop");
}

/// A patch with one field changed, and the name the error must mention.
fn broken(
    field: &'static str,
    change: impl FnOnce(&mut SettingsPatch),
) -> (&'static str, SettingsPatch) {
    let mut bad = patch();
    change(&mut bad);
    (field, bad)
}

/// One invalid value per field; `file` is a file, so not a usable folder.
fn invalid_patches(dir: &Path, file: &Path) -> [(&'static str, SettingsPatch); 16] {
    let text = |p: &Path| Some(p.to_string_lossy().into_owned());
    let own = |s: &str| Some(s.to_string());
    let seconds = "replay_duration_seconds";
    [
        broken(seconds, |p| p.replay_duration_seconds = Some(4)),
        broken(seconds, |p| p.replay_duration_seconds = Some(61)),
        broken("hotkey", |p| p.hotkey = own("F9")),
        broken("hotkey", |p| p.hotkey = own("Ctrl+Foo")),
        broken("output_dir", |p| p.output_dir = own(r"relative\dir")),
        broken("output_dir", |p| p.output_dir = text(file)),
        broken("output_dir", |p| {
            p.output_dir = text(&dir.join("..").join("x"))
        }),
        broken("output_dir", |p| p.output_dir = text(&file.join("child"))),
        broken("output_resolution", |p| p.output_resolution = own("4k")),
        broken("quality_preset", |p| p.quality_preset = own("turbo")),
        broken("fps", |p| p.fps = Some(45)),
        broken("fps", |p| p.fps = Some(0)),
        broken("bitrate_kbps", |p| p.bitrate_kbps = Some(999)),
        broken("codec", |p| p.codec = own("vp9")),
        broken("codec", |p| p.codec = own("av1")),
        broken("mic_device_id", |p| p.mic_device_id = own("bad\u{7}id")),
    ]
}

#[test]
pub(super) fn update_settings_rejects_each_invalid_field_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("f.txt");
    std::fs::write(&file, b"x").unwrap();
    let calls = Calls::default();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.attach_capture_runner(fake_runner(&calls, None, None));
    service.list_encoders = fake_encoders; // AV1 without hardware
    let before = service.ipc_config();

    for (field, bad) in invalid_patches(dir.path(), &file) {
        let err = service.update_settings(&bad).unwrap_err().to_string();
        assert!(err.contains(field), "{field} not named in: {err}");
    }
    assert_eq!(service.ipc_config(), before);
    assert!(calls.lock().unwrap().is_empty(), "nothing restarted");
}

#[test]
pub(super) fn update_settings_is_atomic_one_bad_field_rejects_the_whole_patch() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.attach_capture_runner(fake_runner(&calls, None, None));
    let before = service.ipc_config();
    let err = service
        .update_settings(&SettingsPatch {
            fps: Some(60),
            replay_duration_seconds: Some(30),
            hotkey: Some("Ctrl+Foo".into()),
            ..patch()
        })
        .unwrap_err();
    assert!(err.to_string().contains("hotkey"));
    assert_eq!(service.ipc_config(), before);
    assert!(calls.lock().unwrap().is_empty());
}

#[test]
pub(super) fn quality_preset_sets_fps_and_bitrate_and_manual_values_make_it_custom() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    let preset = |name: &str| SettingsPatch {
        quality_preset: Some(name.into()),
        ..patch()
    };
    let state = |s: &EngineService| {
        (
            s.config().target_fps,
            s.config().target_bitrate_kbps,
            s.config().quality_preset.clone(),
        )
    };

    service.update_settings(&preset("alta")).unwrap();
    assert_eq!(state(&service), (60, 30_000, "alta".to_string()));
    service.update_settings(&preset("Rendimiento")).unwrap();
    assert_eq!(state(&service), (30, 8_000, "rendimiento".to_string()));

    // Manual fps no longer matches the preset.
    service
        .update_settings(&SettingsPatch {
            fps: Some(60),
            ..patch()
        })
        .unwrap();
    assert_eq!(state(&service), (60, 8_000, "personalizado".to_string()));
    // "personalizado" alone keeps the manual values.
    service.update_settings(&preset("personalizado")).unwrap();
    assert_eq!(state(&service), (60, 8_000, "personalizado".to_string()));
    // Explicit values in the same patch win over the preset.
    service
        .update_settings(&SettingsPatch {
            quality_preset: Some("equilibrado".into()),
            fps: Some(30),
            ..patch()
        })
        .unwrap();
    assert_eq!(state(&service), (30, 16_000, "personalizado".to_string()));
    // Matching values keep the preset.
    service
        .update_settings(&SettingsPatch {
            quality_preset: Some("alta".into()),
            fps: Some(60),
            bitrate_kbps: Some(30_000),
            ..patch()
        })
        .unwrap();
    assert_eq!(state(&service).2, "alta");
}

#[test]
pub(super) fn replay_duration_change_resizes_and_clears_the_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap(); // 5 s * 30 fps
    service.start_replay().unwrap();
    for _ in 0..200 {
        service.record_tick();
    }
    assert_eq!(service.status().buffer_usage_percent, 100.0);

    service
        .update_settings(&SettingsPatch {
            replay_duration_seconds: Some(10),
            ..patch()
        })
        .unwrap();
    assert_eq!(service.status().replay_duration_seconds, 10);
    assert_eq!(service.status().buffer_usage_percent, 0.0);
    assert_eq!(service.state(), EngineState::Capturing, "no restart needed");
    for _ in 0..200 {
        service.record_tick();
    }
    assert_eq!(service.status().buffer_usage_percent, 66.7); // 200 of 300
}

#[test]
pub(super) fn capture_affecting_changes_restart_the_pipeline_once() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let runner = fake_runner(&calls, None, None);
    let audio = runner.audio.clone();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.attach_capture_runner(runner);
    service.set_source("monitor:0").unwrap();
    let restarts = || calls.lock().unwrap().len();
    assert_eq!(restarts(), 1);

    service
        .update_settings(&SettingsPatch {
            fps: Some(60),
            bitrate_kbps: Some(9_000),
            system_audio_enabled: Some(false),
            mic_enabled: Some(true),
            output_resolution: Some("720p".into()),
            ..patch()
        })
        .unwrap();
    assert_eq!(restarts(), 2, "one restart for the whole patch");
    assert_eq!(
        calls.lock().unwrap().last().unwrap(),
        &("monitor:0".to_string(), 60, 9_000, Codec::H264)
    );
    assert!(!audio.load(std::sync::atomic::Ordering::SeqCst));
    assert!(!service.config().system_audio_enabled && service.config().mic_enabled);

    // Not capture-affecting, or unchanged: no restart.
    service
        .update_settings(&SettingsPatch {
            replay_duration_seconds: Some(20),
            hotkey: Some("Alt+F10".into()),
            system_audio_enabled: Some(false),
            fps: Some(60),
            ..patch()
        })
        .unwrap();
    assert_eq!(restarts(), 2);
}

#[test]
pub(super) fn failed_restart_changes_nothing_and_restores_audio_and_hotkey() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let runner = fake_runner(&calls, None, Some(5_000));
    let audio = runner.audio.clone();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.attach_capture_runner(runner);
    service.set_hotkey_binding(fake_hotkey("Ctrl+Shift+F9", &[]));
    let before = service.ipc_config();

    let err = service.update_settings(&SettingsPatch {
        bitrate_kbps: Some(5_000),
        system_audio_enabled: Some(false),
        hotkey: Some("Alt+F10".into()),
        replay_duration_seconds: Some(30),
        ..patch()
    });
    assert!(err.is_err());
    assert_eq!(service.ipc_config(), before);
    assert!(audio.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(service.status().hotkey, "Ctrl+Shift+F9");
    assert_eq!(service.status().replay_duration_seconds, 5);
}

#[test]
pub(super) fn settings_survive_persist_and_reload() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.set_config_path(Some(config_path.clone()));
    service
        .update_settings(&SettingsPatch {
            replay_duration_seconds: Some(45),
            hotkey: Some("Alt+F10".into()),
            replay_enabled: Some(false),
            system_audio_enabled: Some(false),
            mic_enabled: Some(true),
            mic_device_id: Some("m1".into()),
            output_resolution: Some("1080p".into()),
            quality_preset: Some("alta".into()),
            ..patch()
        })
        .unwrap();
    service.persist_config();

    let (saved, _) = EngineConfig::load_or_default(&config_path).unwrap();
    assert_eq!(saved.replay_duration_seconds, 45);
    assert_eq!(saved.hotkey_save, "Alt+F10");
    assert!(!saved.replay_enabled && !saved.system_audio_enabled && saved.mic_enabled);
    assert_eq!(saved.mic_device_id.as_deref(), Some("m1"));
    assert_eq!(saved.output_resolution, OutputResolution::P1080);
    assert_eq!(saved.quality_preset, "alta");
    assert_eq!((saved.target_fps, saved.target_bitrate_kbps), (60, 30_000));
}

#[test]
pub(super) fn new_takes_initial_source_from_config() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = small_config();
    config.capture_source_id = "window:desktop".to_string();
    let service = EngineService::new(config, dir.path()).unwrap();
    assert_eq!(service.active_source().source_id, "window:desktop");
}
