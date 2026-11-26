//! End-to-end through the real binary: `replay_enabled` is persisted by
//! StartReplay/StopCapture and honoured at startup (`--no-autostart` wins).

#![cfg(windows)]

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use otomachi_common::EngineConfig;
use otomachi_ipc::transport::PipeClient;
use otomachi_ipc::{
    EngineStatus, IpcMessage, MessageType, get_engine_status_request, stop_capture_request,
};

/// Kills the engine process when dropped, also if the test panics.
struct Engine(Child);

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(dir: &Path, pipe: &str, extra: &[&str]) -> Engine {
    Engine(
        Command::new(env!("CARGO_BIN_EXE_otomachi-engine"))
            .args(["--simulated", "--no-hotkey", "--pipe", pipe])
            .arg("--config")
            .arg(dir.join("config.toml"))
            .arg("--output-dir")
            .arg(dir.join("clips"))
            .args(extra)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

async fn connect(pipe: &str) -> PipeClient {
    for _ in 0..250 {
        if let Ok(client) = PipeClient::connect(pipe).await {
            return client;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    panic!("engine did not listen on {pipe}");
}

async fn ask(client: &mut PipeClient, message: IpcMessage) -> EngineStatus {
    match client.request(&message).await.unwrap().message_type {
        MessageType::EngineStatusResponse(status) => status,
        other => panic!("unexpected response: {other:?}"),
    }
}

fn saved_flag(dir: &Path) -> bool {
    EngineConfig::load_or_default(&dir.join("config.toml"))
        .unwrap()
        .0
        .replay_enabled
}

#[tokio::test]
async fn replay_enabled_is_persisted_and_honoured_at_startup() {
    let dir = tempfile::tempdir().unwrap();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let pipe = format!(
        r"\\.\pipe\otomachi-replay-enabled-{}-{nanos}",
        std::process::id()
    );
    std::fs::write(dir.path().join("config.toml"), "replay_enabled = false\n").unwrap();

    // 1. Disabled in the file: starts idle. StartReplay turns it on and saves it.
    let engine = start(dir.path(), &pipe, &[]);
    let mut client = connect(&pipe).await;
    assert!(
        !ask(&mut client, get_engine_status_request(1))
            .await
            .is_recording
    );
    let status = ask(
        &mut client,
        IpcMessage::request(2, MessageType::StartReplay),
    )
    .await;
    assert!(status.is_recording);
    assert!(saved_flag(dir.path()));
    drop(client);
    drop(engine);

    // 2. Enabled in the file: starts capturing. StopCapture turns it off and saves it.
    let engine = start(dir.path(), &pipe, &[]);
    let mut client = connect(&pipe).await;
    assert!(
        ask(&mut client, get_engine_status_request(3))
            .await
            .is_recording
    );
    assert!(!ask(&mut client, stop_capture_request(4)).await.is_recording);
    assert!(!saved_flag(dir.path()));
    drop(client);
    drop(engine);

    // 3. Disabled again: idle after the restart.
    let engine = start(dir.path(), &pipe, &[]);
    let mut client = connect(&pipe).await;
    assert!(
        !ask(&mut client, get_engine_status_request(5))
            .await
            .is_recording
    );
    drop(client);
    drop(engine);

    // 4. `--no-autostart` wins over `replay_enabled = true` and does not change the file.
    std::fs::write(dir.path().join("config.toml"), "replay_enabled = true\n").unwrap();
    let engine = start(dir.path(), &pipe, &["--no-autostart"]);
    let mut client = connect(&pipe).await;
    assert!(
        !ask(&mut client, get_engine_status_request(6))
            .await
            .is_recording
    );
    assert!(saved_flag(dir.path()));
    drop(client);
    drop(engine);
}
