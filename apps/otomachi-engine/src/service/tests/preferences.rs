//! Hotkey, replay toggle, clip folder and audio devices.

use super::*;

#[test]
pub(super) fn hotkey_change_registers_the_new_combo_and_a_taken_one_keeps_the_old() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    // No owner (simulated): the configured combo is shown, not registered.
    assert_eq!(service.status().hotkey, "Ctrl+Shift+F9");
    assert!(!service.status().hotkey_registered);

    service.set_hotkey_binding(fake_hotkey("Ctrl+Shift+F9", &["Ctrl+Alt+F1"]));
    assert!(service.status().hotkey_registered);

    let set = |combo: &str| SettingsPatch {
        hotkey: Some(combo.into()),
        ..patch()
    };
    service.update_settings(&set("Alt+F10")).unwrap();
    assert_eq!(service.status().hotkey, "Alt+F10");
    assert_eq!(service.ipc_config().hotkey, "Alt+F10");
    assert_eq!(service.config().hotkey_save, "Alt+F10");

    let err = service.update_settings(&set("Ctrl+Alt+F1")).unwrap_err();
    assert!(matches!(
        err,
        OtomachiError::Config(ConfigError::HotkeyInUse)
    ));
    assert_eq!(
        ConfigError::HotkeyInUse.to_string(),
        "Atajo en uso por otra aplicación"
    );
    assert_eq!(service.status().hotkey, "Alt+F10", "old combo stays");
    assert!(service.status().hotkey_registered);
    assert_eq!(service.config().hotkey_save, "Alt+F10");
}

#[test]
pub(super) fn replay_enabled_starts_and_stops_capture_and_is_kept_in_config() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    assert!(service.config().replay_enabled);
    service.start_replay().unwrap();

    let set = |on| SettingsPatch {
        replay_enabled: Some(on),
        ..patch()
    };
    service.update_settings(&set(false)).unwrap();
    assert_eq!(service.state(), EngineState::Ready);
    assert!(!service.config().replay_enabled && !service.ipc_config().replay_enabled);
    service.update_settings(&set(true)).unwrap();
    assert_eq!(service.state(), EngineState::Capturing);
    assert!(service.config().replay_enabled);

    service.set_replay_enabled(false);
    assert!(!service.ipc_config().replay_enabled);

    service.fail("boom");
    let err = service.update_settings(&set(true)).unwrap_err();
    assert!(err.to_string().contains("replay_enabled"), "{err}");
}

#[tokio::test]
pub(super) async fn output_dir_change_writes_clips_there_and_they_can_still_be_deleted() {
    let lib = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let clips = other.path().join("my clips").join("sub"); // does not exist yet
    let mut service = EngineService::new(small_config(), lib.path()).unwrap();
    service.start_replay().unwrap();
    for _ in 0..10 {
        service.record_tick();
    }

    service
        .update_settings(&SettingsPatch {
            output_dir: Some(clips.to_string_lossy().into_owned()),
            ..patch()
        })
        .unwrap();
    assert!(clips.is_dir());
    assert_eq!(service.ipc_config().output_path, clips.to_string_lossy());
    assert_eq!(
        service.config().output_dir.as_deref(),
        Some(clips.as_path())
    );

    let saved = service.save_replay("moved", 5).await.unwrap();
    assert!(saved.path.starts_with(&clips) && saved.path.exists());
    assert!(lib.path().join("clips.db").exists(), "library DB stays put");
    assert!(!lib.path().join(saved.path.file_name().unwrap()).exists());

    // M9: the configured folder is allowed, so the clip is really deleted.
    let report = service
        .storage()
        .delete_clip_and_files(&saved.id)
        .await
        .unwrap();
    assert_eq!(report.removed.len(), 1);
    assert!(report.skipped_outside.is_empty());
    assert!(!saved.path.exists());

    // "" goes back to the library folder.
    service
        .update_settings(&SettingsPatch {
            output_dir: Some(String::new()),
            ..patch()
        })
        .unwrap();
    assert_eq!(
        service.ipc_config().output_path,
        lib.path().to_string_lossy()
    );
    assert_eq!(service.config().output_dir, None);
}

#[test]
pub(super) fn output_dir_text_rules() {
    assert_eq!(parse_output_dir("  ").unwrap(), None);
    assert!(parse_output_dir(r"C:\").unwrap_err().contains("drive root"));
    assert!(parse_output_dir("rel").unwrap_err().contains("absolute"));
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        parse_output_dir(dir.path().to_str().unwrap()).unwrap(),
        Some(dir.path().to_path_buf())
    );
}

#[test]
pub(super) fn audio_devices_empty_when_simulated_and_mic_id_must_be_a_microphone() {
    let dir = tempfile::tempdir().unwrap();
    let mut simulated = EngineService::new(small_config(), dir.path()).unwrap();
    simulated.list_audio_devices = fake_devices;
    assert!(simulated.audio_devices().is_empty());

    let calls = Calls::default();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.attach_capture_runner(fake_runner(&calls, None, None));
    service.list_audio_devices = fake_devices;
    assert_eq!(service.audio_devices().len(), 3);

    let mic = |id: &str| SettingsPatch {
        mic_device_id: Some(id.into()),
        ..patch()
    };
    service.update_settings(&mic("m2")).unwrap();
    assert_eq!(service.config().mic_device_id.as_deref(), Some("m2"));
    assert_eq!(service.ipc_config().mic_device_id.as_deref(), Some("m2"));
    for bad in ["nope", "r1"] {
        let err = service.update_settings(&mic(bad)).unwrap_err();
        assert!(err.to_string().contains("mic_device_id"), "{bad}: {err}");
    }
    assert_eq!(service.config().mic_device_id.as_deref(), Some("m2"));
    service.update_settings(&mic("")).unwrap();
    assert_eq!(service.config().mic_device_id, None);
}

#[cfg(windows)]
#[test]
pub(super) fn real_audio_devices_have_known_kinds() {
    for d in real_audio_devices() {
        assert!(d.kind == "render" || d.kind == "capture");
        assert!(!d.id.is_empty());
    }
}
