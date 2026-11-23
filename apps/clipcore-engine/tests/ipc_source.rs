//! End-to-end test (simulated engine): source selection over a Named Pipe.

#![cfg(windows)]

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clipcore_common::EngineConfig;
use clipcore_engine::server::run_server;
use clipcore_engine::service::EngineService;
use clipcore_ipc::transport::PipeClient;
use clipcore_ipc::{
    MessageType, get_active_source_request, get_config_request, get_engine_status_request,
    set_source_request,
};
use tokio::sync::Mutex;

fn unique_pipe_name() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!(
        r"\\.\pipe\clipcore-engine-source-test-{}-{nanos}",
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
async fn set_source_over_pipe_updates_config_and_active_source() {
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

    // Simulated mode starts on the placeholder `monitor:0`, no frame yet.
    let active = client
        .request(&get_active_source_request(1))
        .await
        .expect("active source request");
    assert_eq!(
        active.message_type,
        MessageType::ActiveSourceResponse {
            source_id: "monitor:0".to_string(),
            width: 0,
            height: 0,
        }
    );

    // Switching succeeds, answers with the engine status and clears the buffer.
    let switched = client
        .request(&set_source_request(2, "window:desktop".to_string()))
        .await
        .expect("set source request");
    match switched.message_type {
        MessageType::EngineStatusResponse(status) => {
            assert_eq!(status.state, "Capturing");
            assert_eq!(status.buffer_usage_percent, 0.0);
        }
        other => panic!("unexpected set source response: {other:?}"),
    }

    let config = client
        .request(&get_config_request(3))
        .await
        .expect("config request");
    match config.message_type {
        MessageType::ConfigResponse(config) => {
            assert_eq!(config.capture_source_id, "window:desktop");
        }
        other => panic!("unexpected config response: {other:?}"),
    }

    let active = client
        .request(&get_active_source_request(4))
        .await
        .expect("active source request");
    match active.message_type {
        MessageType::ActiveSourceResponse { source_id, .. } => {
            assert_eq!(source_id, "window:desktop");
        }
        other => panic!("unexpected active source response: {other:?}"),
    }

    // An unknown source is rejected and the previous one stays active.
    let rejected = client
        .request(&set_source_request(5, "monitor:9".to_string()))
        .await
        .expect("rejected set source request");
    assert!(
        matches!(rejected.message_type, MessageType::ErrorResponse { .. }),
        "expected ErrorResponse, got {:?}",
        rejected.message_type
    );
    let active = client
        .request(&get_active_source_request(6))
        .await
        .expect("active source request");
    match active.message_type {
        MessageType::ActiveSourceResponse { source_id, .. } => {
            assert_eq!(source_id, "window:desktop");
        }
        other => panic!("unexpected active source response: {other:?}"),
    }

    let status = client
        .request(&get_engine_status_request(7))
        .await
        .expect("status request");
    assert!(matches!(
        status.message_type,
        MessageType::EngineStatusResponse(_)
    ));

    server_task.abort();
}
