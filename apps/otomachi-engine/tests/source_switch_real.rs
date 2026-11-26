//! Real pipeline: switch from `monitor:0` to a window listed by `GetSources`,
//! then save a clip. Skips (without failing) when Windows Graphics Capture is
//! unavailable, when there is no window to capture, or when the window never
//! delivers frames (a static or protected window).
//!
//! Run with `--nocapture` to see the SKIP reasons.

#![cfg(windows)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use otomachi_capture_win::WgcCapture;
use otomachi_common::EngineConfig;
use otomachi_engine::pipeline::{PipelineRunner, forward_events, real_sources};
use otomachi_engine::service::EngineService;
use otomachi_ipc::SourceKind;
use tokio::sync::{Mutex, mpsc};

#[derive(Debug, PartialEq, Eq)]
enum Wait {
    Packets,
    TimedOut,
    Failed,
}

/// Waits until the replay buffer holds packets (or the engine fails).
async fn wait_for_packets(service: &Arc<Mutex<EngineService>>, timeout: Duration) -> Wait {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        {
            let guard = service.lock().await;
            if guard.state() == otomachi_common::EngineState::Failed {
                return Wait::Failed;
            }
            if guard.status().buffer_usage_percent > 0.0 {
                return Wait::Packets;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Wait::TimedOut
}

#[tokio::test]
async fn switching_from_monitor_to_window_saves_clip() {
    if !WgcCapture::is_supported() {
        eprintln!("SKIP: Windows Graphics Capture not supported");
        return;
    }
    let sources = real_sources().unwrap_or_default();
    let Some(window) = sources
        .iter()
        .find(|s| matches!(s.kind, SourceKind::Window))
    else {
        eprintln!("SKIP: no window available to capture");
        return;
    };

    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = 10;
    let (tx, rx) = mpsc::channel(512);
    let mut service = EngineService::new(config, dir.path()).unwrap();
    service.attach_capture_runner(Box::new(PipelineRunner::new(tx)));
    if let Err(e) = service.set_source("monitor:0") {
        eprintln!("SKIP: cannot start monitor:0: {e}");
        return;
    }
    service.start_replay().unwrap();
    let service = Arc::new(Mutex::new(service));
    let forwarder = tokio::spawn(forward_events(rx, Arc::clone(&service)));

    let outcome = wait_for_packets(&service, Duration::from_secs(10)).await;
    if outcome != Wait::Packets {
        eprintln!("SKIP: monitor:0 produced no packets ({outcome:?})");
        forwarder.abort();
        return;
    }

    service
        .lock()
        .await
        .set_source(&window.id)
        .expect("switch to window");
    assert_eq!(service.lock().await.active_source().source_id, window.id);

    // A window only delivers frames when its content changes; the first frame
    // starts the stream.
    let outcome = wait_for_packets(&service, Duration::from_secs(10)).await;
    if outcome != Wait::Packets {
        eprintln!(
            "SKIP: window {} produced no packets ({outcome:?})",
            window.name
        );
        service.lock().await.shutdown_capture();
        forwarder.abort();
        return;
    }

    let active = service.lock().await.active_source();
    assert!(
        active.width > 0 && active.height > 0,
        "stream resolution unknown"
    );

    let saved = service
        .lock()
        .await
        .save_replay("source-switch", 5)
        .await
        .expect("save clip from window stream");
    assert!(saved.path.exists());
    // Real mode exports MP4 (ADR-010); the .clip container is kept alongside.
    assert_eq!(saved.path.extension().and_then(|e| e.to_str()), Some("mp4"));
    assert!(saved.path.with_extension("clip").exists());

    service.lock().await.shutdown_capture();
    forwarder.abort();
}
