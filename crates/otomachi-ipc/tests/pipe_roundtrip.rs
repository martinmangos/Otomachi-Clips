//! Windows Named Pipe round-trip test for the IPC transport.
//!
//! Skipped automatically on non-Windows platforms.

#![cfg(windows)]

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use otomachi_ipc::transport::{PipeClient, PipeServer};
use otomachi_ipc::{EngineStatus, IpcMessage, MessageType, get_engine_status_request};

fn unique_pipe_name() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!(r"\\.\pipe\otomachi-test-{}-{nanos}", std::process::id())
}

async fn connect_with_retry(pipe_name: &str) -> PipeClient {
    for _ in 0..100 {
        match PipeClient::connect(pipe_name).await {
            Ok(client) => return client,
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
    panic!("server did not start listening on {pipe_name}");
}

#[tokio::test]
async fn named_pipe_request_response_roundtrip() {
    let pipe_name = unique_pipe_name();
    let server_name = pipe_name.clone();

    let server = tokio::spawn(async move {
        let mut server = PipeServer::new(server_name);
        let mut connection = server.accept().await.expect("accept");
        let request = connection.recv().await.expect("recv request");

        assert_eq!(request.sequence_id, 7);
        assert!(matches!(request.message_type, MessageType::GetEngineStatus));

        let response = IpcMessage::response(
            request.sequence_id,
            MessageType::EngineStatusResponse(EngineStatus {
                state: "Capturing".to_string(),
                fps: 60,
                bitrate_kbps: 16_000,
                replay_duration_seconds: 60,
                buffer_usage_percent: 12.5,
                is_recording: true,
                encoder: None,
                encoder_hardware: None,
                last_error: None,
                codec: None,
                hotkey: String::new(),
                hotkey_registered: false,
                clips_saved: 0,
                last_clip: None,
                last_save_error: None,
                warning: None,
                encoder_adapter: None,
                gpu_path: None,
                capture_target: None,
            }),
            String::new(),
        );
        connection.send(&response).await.expect("send response");
    });

    let mut client = connect_with_retry(&pipe_name).await;
    let response = client
        .request(&get_engine_status_request(7))
        .await
        .expect("request");

    assert_eq!(response.sequence_id, 7);
    match response.message_type {
        MessageType::EngineStatusResponse(status) => {
            assert_eq!(status.state, "Capturing");
            assert!(status.is_recording);
            assert_eq!(status.fps, 60);
        }
        other => panic!("unexpected response: {other:?}"),
    }

    server.await.expect("server task");
}
