//! End-to-end test: real Named Pipe server + engine service + save flow.

#![cfg(windows)]

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clipcore_common::EngineConfig;
use clipcore_engine::server::run_server;
use clipcore_engine::service::EngineService;
use clipcore_ipc::transport::PipeClient;
use clipcore_ipc::{
    MessageType, get_engine_status_request, save_replay_request, stop_capture_request,
};
use tokio::sync::Mutex;

fn unique_pipe_name() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!(
        r"\\.\pipe\clipcore-engine-test-{}-{nanos}",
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

#[tokio::test]
async fn engine_ipc_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = 5;
    config.target_fps = 30;

    let mut service = EngineService::new(config, dir.path()).unwrap();
    service.start_replay().unwrap();
    for _ in 0..12 {
        service.record_tick();
    }
    let service = Arc::new(Mutex::new(service));

    let pipe_name = unique_pipe_name();
    let server_name = pipe_name.clone();
    let server_service = Arc::clone(&service);
    let server_task = tokio::spawn(async move {
        let _ = run_server(&server_name, server_service, Default::default()).await;
    });

    let mut client = connect_with_retry(&pipe_name).await;

    let status = client
        .request(&get_engine_status_request(1))
        .await
        .expect("status request");
    match status.message_type {
        MessageType::EngineStatusResponse(status) => {
            assert_eq!(status.state, "Capturing");
            assert!(status.is_recording);
            assert_eq!(status.fps, 30);
            assert!(status.buffer_usage_percent > 0.0);
        }
        other => panic!("unexpected status response: {other:?}"),
    }

    let saved = client
        .request(&save_replay_request(2, "e2e".to_string(), 5))
        .await
        .expect("save request");
    let clip_path = match saved.message_type {
        MessageType::ReplaySaved { clip_id, path } => {
            assert!(!clip_id.is_empty());
            path
        }
        other => panic!("unexpected save response: {other:?}"),
    };
    assert!(std::path::Path::new(&clip_path).exists());

    let stopped = client
        .request(&stop_capture_request(3))
        .await
        .expect("stop request");
    match stopped.message_type {
        MessageType::EngineStatusResponse(status) => {
            assert_eq!(status.state, "Ready");
            assert!(!status.is_recording);
        }
        other => panic!("unexpected stop response: {other:?}"),
    }

    server_task.abort();
}
