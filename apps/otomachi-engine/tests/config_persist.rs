//! End-to-end: changes received over the Named Pipe are written to the config
//! file, and a second engine start loads them. Simulated capture (no hardware).

#![cfg(windows)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use otomachi_common::{EngineConfig, LoadOutcome};
use otomachi_engine::server::run_server;
use otomachi_engine::service::EngineService;
use otomachi_ipc::transport::PipeClient;
use otomachi_ipc::{
    EngineStatus, MessageType, get_active_source_request, get_encoders_request,
    get_engine_status_request, reconfigure_request, set_source_request,
};
use tokio::sync::Mutex;

fn unique_pipe_name() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!(
        r"\\.\pipe\otomachi-config-test-{}-{nanos}",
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

/// Starts the engine the way `main` does with a config file: load the file,
/// build the service, serve IPC. Returns the load outcome, a client and the
/// server task.
async fn start_engine(
    config_path: &Path,
    output_dir: &Path,
) -> (LoadOutcome, PipeClient, tokio::task::JoinHandle<()>) {
    let (config, outcome) = EngineConfig::load_or_default(config_path).unwrap();
    let mut service = EngineService::new(config, output_dir).unwrap();
    service.set_config_path(Some(config_path.to_path_buf()));
    let service = Arc::new(Mutex::new(service));

    let pipe_name = unique_pipe_name();
    let server_name = pipe_name.clone();
    let server_service = Arc::clone(&service);
    let server_task = tokio::spawn(async move {
        let _ = run_server(&server_name, server_service, Default::default()).await;
    });

    let client = connect_with_retry(&pipe_name).await;
    (outcome, client, server_task)
}

fn status_of(message: MessageType) -> EngineStatus {
    match message {
        MessageType::EngineStatusResponse(status) => status,
        other => panic!("unexpected response: {other:?}"),
    }
}

#[tokio::test]
async fn ipc_changes_persist_and_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    let output_dir = dir.path().join("clips");

    // First start: there is no config file yet.
    let (outcome, mut client, server) = start_engine(&config_path, &output_dir).await;
    assert_eq!(outcome, LoadOutcome::Missing);

    let reply = client
        .request(&reconfigure_request(1, 30, 9_000, None))
        .await
        .expect("reconfigure request");
    assert_eq!(status_of(reply.message_type).fps, 30);

    let reply = client
        .request(&set_source_request(2, "window:desktop".to_string()))
        .await
        .expect("set source request");
    assert!(matches!(
        reply.message_type,
        MessageType::EngineStatusResponse(_)
    ));

    // A rejected change is answered with an error and must not reach the file.
    let reply = client
        .request(&reconfigure_request(3, 0, 9_000, None))
        .await
        .expect("invalid reconfigure request");
    assert!(matches!(
        reply.message_type,
        MessageType::ErrorResponse { .. }
    ));
    server.abort();

    let (saved, outcome) = EngineConfig::load_or_default(&config_path).unwrap();
    assert_eq!(outcome, LoadOutcome::Loaded);
    assert_eq!(saved.target_fps, 30);
    assert_eq!(saved.target_bitrate_kbps, 9_000);
    assert_eq!(saved.capture_source_id, "window:desktop");

    // Second start: the saved settings are the engine's starting point.
    let (outcome, mut client, server) = start_engine(&config_path, &output_dir).await;
    assert_eq!(outcome, LoadOutcome::Loaded);

    let status = status_of(
        client
            .request(&get_engine_status_request(4))
            .await
            .expect("status request")
            .message_type,
    );
    assert_eq!(status.fps, 30);
    assert_eq!(status.bitrate_kbps, 9_000);

    let active = client
        .request(&get_active_source_request(5))
        .await
        .expect("active source request");
    match active.message_type {
        MessageType::ActiveSourceResponse { source_id, .. } => {
            assert_eq!(source_id, "window:desktop");
        }
        other => panic!("unexpected active source response: {other:?}"),
    }
    server.abort();
}

#[tokio::test]
async fn codec_requests_are_validated_over_the_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    let (_, mut client, server) = start_engine(&config_path, &dir.path().join("clips")).await;

    // Simulated engine: only a fixed H.264 entry is offered.
    let reply = client
        .request(&get_encoders_request(1))
        .await
        .expect("encoders request");
    match reply.message_type {
        MessageType::EncodersResponse(list) => {
            assert!(!list.is_empty() && list.iter().all(|e| e.codec == "h264"));
        }
        other => panic!("unexpected encoders response: {other:?}"),
    }

    // Unknown codec and a codec without hardware encoder are errors; nothing is saved.
    for (seq, codec) in [(2, "vp9"), (3, "hevc")] {
        let reply = client
            .request(&reconfigure_request(
                seq,
                30,
                9_000,
                Some(codec.to_string()),
            ))
            .await
            .expect("codec request");
        assert!(
            matches!(reply.message_type, MessageType::ErrorResponse { .. }),
            "{codec} must be rejected: {:?}",
            reply.message_type
        );
    }
    assert!(!config_path.exists(), "a rejected change must not be saved");
    server.abort();
}
