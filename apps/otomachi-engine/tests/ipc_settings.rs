//! ADR-022 over a real Named Pipe: `UpdateSettings`, `GetAudioDevices`, the
//! saved-clip fields of the status, and the real global hotkey re-registration.
//! Simulated capture (no hardware).

#![cfg(windows)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use otomachi_common::EngineConfig;
use otomachi_engine::hotkey::{HotkeyBinding, HotkeyController};
use otomachi_engine::server::run_server;
use otomachi_engine::service::EngineService;
use otomachi_ipc::transport::PipeClient;
use otomachi_ipc::{
    EngineConfig as IpcConfig, EngineStatus, IpcMessage, MessageType, SettingsPatch,
    get_audio_devices_request, get_config_request, get_engine_status_request, reconfigure_request,
    save_replay_request_from, update_settings_request,
};
use tokio::sync::Mutex;

fn unique_pipe_name() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!(
        r"\\.\pipe\otomachi-settings-test-{}-{nanos}",
        std::process::id()
    )
}

async fn connect_with_retry(pipe_name: &str) -> PipeClient {
    for _ in 0..100 {
        match PipeClient::connect(pipe_name).await {
            Ok(client) => return client,
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
    panic!("engine server did not start on {pipe_name}");
}

struct Harness {
    client: PipeClient,
    service: Arc<Mutex<EngineService>>,
    server: tokio::task::JoinHandle<()>,
    seq: u64,
}

impl Harness {
    async fn start(config_path: &Path, output_dir: &Path) -> Self {
        let mut config = EngineConfig::default();
        config.replay_duration_seconds = 5;
        config.target_fps = 30;
        let mut service = EngineService::new(config, output_dir).unwrap();
        service.set_config_path(Some(config_path.to_path_buf()));
        service.start_replay().unwrap();
        let service = Arc::new(Mutex::new(service));

        let pipe_name = unique_pipe_name();
        let (name, svc) = (pipe_name.clone(), Arc::clone(&service));
        let server = tokio::spawn(async move {
            let _ = run_server(&name, svc, Default::default()).await;
        });
        Self {
            client: connect_with_retry(&pipe_name).await,
            service,
            server,
            seq: 0,
        }
    }

    async fn call(&mut self, build: impl FnOnce(u64) -> IpcMessage) -> MessageType {
        self.seq += 1;
        self.client
            .request(&build(self.seq))
            .await
            .expect("request")
            .message_type
    }

    async fn status(&mut self) -> EngineStatus {
        match self.call(get_engine_status_request).await {
            MessageType::EngineStatusResponse(status) => status,
            other => panic!("unexpected response: {other:?}"),
        }
    }

    async fn config(&mut self) -> IpcConfig {
        match self.call(get_config_request).await {
            MessageType::ConfigResponse(config) => config,
            other => panic!("unexpected response: {other:?}"),
        }
    }

    async fn update(&mut self, patch: SettingsPatch) -> MessageType {
        self.call(|seq| update_settings_request(seq, patch)).await
    }
}

fn error_text(message: MessageType) -> String {
    match message {
        MessageType::ErrorResponse { message } => message,
        other => panic!("expected an error, got {other:?}"),
    }
}

#[tokio::test]
async fn update_settings_applies_persists_and_rejects_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    let mut h = Harness::start(&config_path, &dir.path().join("clips")).await;

    let reply = h
        .update(SettingsPatch {
            replay_duration_seconds: Some(30),
            quality_preset: Some("alta".into()),
            output_resolution: Some("720p".into()),
            mic_enabled: Some(true),
            mic_device_id: Some(String::new()),
            ..SettingsPatch::default()
        })
        .await;
    match reply {
        MessageType::EngineStatusResponse(status) => {
            assert_eq!(status.replay_duration_seconds, 30);
            assert_eq!((status.fps, status.bitrate_kbps), (60, 30_000));
        }
        other => panic!("unexpected response: {other:?}"),
    }

    let config = h.config().await;
    assert_eq!(config.quality_preset, "alta");
    assert_eq!(config.output_resolution, "720p");
    assert!(config.mic_enabled && config.replay_enabled && config.system_audio_enabled);
    assert_eq!(config.mic_device_id, None);
    let (saved, _) = EngineConfig::load_or_default(&config_path).unwrap();
    assert_eq!(saved.replay_duration_seconds, 30);
    assert_eq!(saved.target_fps, 60);

    // One bad field: the error names it and the good ones are not applied either.
    let message = error_text(
        h.update(SettingsPatch {
            replay_duration_seconds: Some(45),
            fps: Some(45),
            ..SettingsPatch::default()
        })
        .await,
    );
    assert!(message.contains("fps"), "{message}");
    assert_eq!(h.config().await.replay_duration_seconds, 30);
    let (saved, _) = EngineConfig::load_or_default(&config_path).unwrap();
    assert_eq!(saved.replay_duration_seconds, 30);

    // Simulated engine: no audio devices. Old Reconfigure still works.
    assert_eq!(
        h.call(get_audio_devices_request).await,
        MessageType::AudioDevicesResponse(Vec::new())
    );
    let reply = h
        .call(|seq| reconfigure_request(seq, 144, 9_000, None))
        .await;
    assert!(matches!(reply, MessageType::EngineStatusResponse(s) if s.fps == 144));
    assert_eq!(h.config().await.quality_preset, "personalizado");
    h.server.abort();
}

/// `N` combinations nothing on this PC holds right now (keyboard utilities
/// take some): found by binding each and letting go.
fn free_combos<const N: usize>(modifiers: &str) -> [String; N] {
    let mut free = (13..=24)
        .map(|key| format!("{modifiers}+F{key}"))
        .filter(|combo| {
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            HotkeyController::with_events(tx).rebind(combo).is_ok()
        });
    std::array::from_fn(|_| free.next().expect("enough free combinations"))
}

#[tokio::test]
async fn hotkey_is_reregistered_and_a_taken_combo_keeps_the_old_one() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    let mut h = Harness::start(&config_path, &dir.path().join("clips")).await;
    let controller = HotkeyController::new(&h.service);
    h.service
        .lock()
        .await
        .set_hotkey_binding(Box::new(controller));
    let set = |combo: &str| SettingsPatch {
        hotkey: Some(combo.into()),
        ..SettingsPatch::default()
    };

    // Registrations are system-wide: use combinations nothing else holds.
    let [first, second, taken] = free_combos("Alt+Shift");
    assert!(matches!(
        h.update(set(&first)).await,
        MessageType::EngineStatusResponse(s) if s.hotkey == first && s.hotkey_registered
    ));
    assert!(matches!(
        h.update(set(&second)).await,
        MessageType::EngineStatusResponse(s) if s.hotkey == second && s.hotkey_registered
    ));

    // Another registration holds the third: the request fails, the second stays.
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut squatter = HotkeyController::with_events(tx);
    squatter.rebind(&taken).unwrap();
    let message = error_text(h.update(set(&taken)).await);
    assert_eq!(message, "Atajo en uso por otra aplicación");
    let status = h.status().await;
    assert_eq!(status.hotkey, second);
    assert!(status.hotkey_registered);
    let (saved, _) = EngineConfig::load_or_default(&config_path).unwrap();
    assert_eq!(saved.hotkey_save, second);

    let message = error_text(h.update(set("Ctrl+Foo")).await);
    assert!(message.contains("hotkey"), "{message}");

    // The failed switch released nothing: the second is still ours, the first
    // is free again.
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut probe = HotkeyController::with_events(tx);
    probe.rebind(&first).expect("the first was released");
    assert!(probe.rebind(&second).is_err());
    h.server.abort();
}

#[tokio::test]
async fn saved_clip_shows_up_in_the_status() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::start(&dir.path().join("config.toml"), &dir.path().join("clips")).await;
    for _ in 0..12 {
        h.service.lock().await.record_tick();
    }
    assert_eq!(h.status().await.clips_saved, 0);

    let reply = h
        .call(|seq| save_replay_request_from(seq, "tray".to_string(), 5, "tray"))
        .await;
    let MessageType::ReplaySaved { clip_id, path } = reply else {
        panic!("unexpected save response: {reply:?}");
    };
    let status = h.status().await;
    assert_eq!(status.clips_saved, 1);
    let last = status.last_clip.expect("last clip");
    assert_eq!(
        (last.id, last.path, last.source),
        (clip_id, path, "tray".into())
    );

    // A request from an older client (no `source`) is labelled "ui".
    let old =
        r#"{"sequence_id":50,"message_type":{"SaveReplay":{"name":"old","duration_seconds":5}}}"#;
    let reply = h
        .client
        .request(&IpcMessage::from_json(old).unwrap())
        .await
        .unwrap();
    assert!(matches!(
        reply.message_type,
        MessageType::ReplaySaved { .. }
    ));
    let status = h.status().await;
    assert_eq!(status.clips_saved, 2);
    assert_eq!(status.last_clip.unwrap().source, "ui");
    assert_eq!(status.last_save_error, None);
    h.server.abort();
}

#[tokio::test]
async fn startup_clips_folder_comes_from_use_output_dir_and_library_stays() {
    let lib = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let clips = other.path().join("clips");
    let mut service = EngineService::new(EngineConfig::default(), lib.path()).unwrap();
    service.use_output_dir(Some(&clips)).unwrap();
    assert!(clips.is_dir());
    assert_eq!(service.ipc_config().output_path, clips.to_string_lossy());
    assert!(lib.path().join("clips.db").exists());
}
