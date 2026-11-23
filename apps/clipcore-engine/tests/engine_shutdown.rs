//! `ShutdownEngine` over the pipe makes the engine process exit with code 0.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use clipcore_ipc::transport::one_shot;
use clipcore_ipc::{MessageType, shutdown_engine_request};

#[tokio::test]
async fn shutdown_engine_exits_with_code_zero() {
    let dir = tempfile::tempdir().unwrap();
    let pipe = format!(r"\\.\pipe\clipcore-shutdown-test-{}", std::process::id());
    let mut child = Command::new(env!("CARGO_BIN_EXE_clipcore-engine"))
        .args(["--simulated", "--no-hotkey", "--no-autostart", "--pipe"])
        .arg(&pipe)
        .arg("--config")
        .arg(dir.path().join("config.toml"))
        .arg("--output-dir")
        .arg(dir.path().join("clips"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    // The pipe appears once the engine is up.
    let request = shutdown_engine_request(1);
    let deadline = Instant::now() + Duration::from_secs(15);
    let response = loop {
        match one_shot(&pipe, &request).await {
            Ok(response) => break response,
            Err(err) => {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    panic!("engine never answered: {err}");
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    };
    assert!(matches!(
        response.message_type,
        MessageType::EngineStatusResponse(_)
    ));

    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("engine did not exit after ShutdownEngine");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status.code(), Some(0));
}
