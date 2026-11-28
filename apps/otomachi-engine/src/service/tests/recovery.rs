//! Automatic recovery and warnings.

use super::*;

#[test]
pub(super) fn fatal_while_capturing_recovers_to_capturing() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let mut service = recovery_service(dir.path(), &calls, true);
    service.handle_pipeline_event(PipelineEvent::Packet(otomachi_encoder::EncodedPacket {
        pts_ns: 0,
        duration: Duration::from_millis(33),
        data: vec![0, 0, 0, 1, 0x65],
        is_keyframe: true,
    }));
    assert!(service.status().buffer_usage_percent > 0.0);
    let restarts = calls.lock().unwrap().len();

    let retry = service
        .handle_pipeline_event(fatal("device removed"))
        .unwrap();
    assert_eq!(retry.delay, RECOVERY_BACKOFF[0]);
    assert_eq!(service.state(), EngineState::Recovering);
    assert_eq!(
        service.status().last_error.as_deref(),
        Some("device removed")
    );

    let timeout = service.retry_recovery(retry.token).unwrap();
    assert_eq!(timeout.delay, RECOVERY_STREAM_TIMEOUT);
    assert_eq!(calls.lock().unwrap().len(), restarts + 1);
    assert_eq!(service.state(), EngineState::Recovering);
    assert_eq!(service.status().buffer_usage_percent, 0.0);

    service.handle_pipeline_event(stream_event());
    assert_eq!(service.state(), EngineState::Capturing);
    assert!(!service.is_capture_paused());
    assert_eq!(service.status().last_error, None);
}

#[test]
pub(super) fn fatal_while_ready_recovers_to_ready_paused() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let mut service = recovery_service(dir.path(), &calls, false);
    assert_eq!(service.state(), EngineState::Ready);

    let retry = service.handle_pipeline_event(fatal("boom")).unwrap();
    let timeout = service.retry_recovery(retry.token).unwrap();
    // The new pipeline must run to produce its stream event.
    assert!(!service.is_capture_paused());
    service.handle_pipeline_event(stream_event());
    assert_eq!(service.state(), EngineState::Ready);
    // The stream-timeout check after success is a no-op.
    assert!(service.retry_recovery(timeout.token).is_none());
    assert!(service.is_capture_paused());
    assert_eq!(service.status().last_error, None);
}

#[test]
pub(super) fn five_failed_attempts_end_in_failed() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let mut service = recovery_service(dir.path(), &calls, true);

    let mut retry = service.handle_pipeline_event(fatal("lost 0"));
    for (i, expected) in RECOVERY_BACKOFF.iter().enumerate() {
        let r = retry.expect("retry scheduled");
        assert_eq!(r.delay, *expected);
        service.retry_recovery(r.token);
        // The restarted pipeline fails again.
        retry = service.handle_pipeline_event(fatal(&format!("lost {}", i + 1)));
    }
    assert!(retry.is_none());
    assert_eq!(service.state(), EngineState::Failed);
    assert_eq!(
        service.status().last_error.as_deref(),
        Some("Capture failed and could not recover after 5 attempts: lost 5")
    );
}

#[test]
pub(super) fn unresolved_dynamic_source_at_startup_is_kept_and_awaited() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.attach_capture_runner(fake_runner(&calls, None, None));
    service.start_replay().unwrap();

    let retry = service
        .wait_for_source("process:game.exe", "not running")
        .expect("retry scheduled");
    assert_eq!(service.state(), EngineState::Recovering);
    assert!(retry.delay <= DYNAMIC_RETRY_DELAY);
    assert_eq!(service.config().capture_source_id, "process:game.exe");

    // The game appears: the retry starts it with the spec and capture resumes.
    service.retry_recovery(retry.token);
    assert_eq!(calls.lock().unwrap().last().unwrap().0, "process:game.exe");
    service.handle_pipeline_event(stream_event());
    assert_eq!(service.state(), EngineState::Capturing);
    assert_eq!(service.config().capture_source_id, "process:game.exe");
}

#[test]
pub(super) fn recovery_delay_dynamic_never_gives_up() {
    assert_eq!(recovery_delay(5, false), None);
    assert_eq!(recovery_delay(0, false), Some(RECOVERY_BACKOFF[0]));
    assert_eq!(recovery_delay(0, true), Some(RECOVERY_BACKOFF[0]));
    assert_eq!(recovery_delay(4, true), Some(DYNAMIC_RETRY_DELAY));
    assert_eq!(recovery_delay(500, true), Some(DYNAMIC_RETRY_DELAY));
}

#[test]
pub(super) fn dynamic_source_is_re_resolved_on_every_retry_and_persisted_as_spec() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let mut service = recovery_service(dir.path(), &calls, true);
    service.set_source("process:game.exe").unwrap();
    service.handle_pipeline_event(stream_event());
    assert_eq!(service.config().capture_source_id, "process:game.exe");

    let mut retry = service.handle_pipeline_event(fatal("window closed"));
    // Game stays closed far beyond the 5 attempts of a fixed source.
    for i in 0..12 {
        let r = retry.expect("dynamic recovery keeps retrying");
        assert!(r.delay <= DYNAMIC_RETRY_DELAY);
        service.retry_recovery(r.token);
        retry = service.handle_pipeline_event(fatal(&format!("not found {i}")));
    }
    assert_eq!(service.state(), EngineState::Recovering);
    let log = calls.lock().unwrap();
    assert!(log.len() > 12);
    // Each retry hands the runner the spec (so it re-resolves), never a pid.
    assert!(
        log.iter()
            .rev()
            .take(12)
            .all(|(id, ..)| id == "process:game.exe")
    );
}

#[test]
pub(super) fn stale_or_repeated_fatal_is_ignored_while_recovering() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let mut service = recovery_service(dir.path(), &calls, true);
    let retry = service.handle_pipeline_event(fatal("a")).unwrap();
    // Same dead pipeline reports again before the restart: not a new failure.
    assert!(service.handle_pipeline_event(fatal("b")).is_none());
    assert_eq!(service.status().last_error.as_deref(), Some("a"));
    assert!(service.retry_recovery(retry.token).is_some());
    // A stream-less repeat after the restart counts, so the retry token moved on.
    assert!(service.handle_pipeline_event(fatal("c")).is_some());
}

#[test]
pub(super) fn restart_without_stream_counts_as_failed_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let mut service = recovery_service(dir.path(), &calls, true);
    let retry = service.handle_pipeline_event(fatal("boom")).unwrap();
    let timeout = service.retry_recovery(retry.token).unwrap();
    let restarts = calls.lock().unwrap().len();

    // No stream event before the timeout: next attempt is scheduled.
    let next = service.retry_recovery(timeout.token).unwrap();
    assert_eq!(next.delay, RECOVERY_BACKOFF[1]);
    assert_eq!(service.state(), EngineState::Recovering);
    assert!(
        service
            .status()
            .last_error
            .unwrap()
            .contains("no video frames")
    );
    service.retry_recovery(next.token);
    assert_eq!(calls.lock().unwrap().len(), restarts + 1);
}

#[tokio::test]
pub(super) async fn stale_generation_fatal_is_dropped_by_forwarder() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let service = recovery_service(dir.path(), &calls, true);
    let generation = service.capture_generation();
    let service = std::sync::Arc::new(tokio::sync::Mutex::new(service));
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    tx.send((generation - 1, fatal("old"))).await.unwrap();
    drop(tx);
    crate::pipeline::forward_events(rx, std::sync::Arc::clone(&service)).await;
    assert_eq!(service.lock().await.state(), EngineState::Capturing);
}

#[test]
pub(super) fn set_source_during_recovery_cancels_pending_retry() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let mut service = recovery_service(dir.path(), &calls, true);
    let retry = service.handle_pipeline_event(fatal("boom")).unwrap();

    service.set_source("window:desktop").unwrap();
    let restarts = calls.lock().unwrap().len();
    assert_eq!(service.state(), EngineState::Capturing);
    assert!(service.retry_recovery(retry.token).is_none());
    assert_eq!(calls.lock().unwrap().len(), restarts);
}

#[test]
pub(super) fn set_source_leaves_failed_when_runner_attached() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let mut service = recovery_service(dir.path(), &calls, false);
    service.fail("boom");
    service.set_source("window:desktop").unwrap();
    assert_eq!(service.state(), EngineState::Ready);
    assert!(service.is_capture_paused());
}

#[test]
pub(super) fn set_source_rejected_after_fatal_failure() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.start_replay().unwrap();
    service.fail("boom");
    assert!(service.set_source("window:desktop").is_err());
}

#[test]
pub(super) fn warning_is_shown_in_status_without_recovery_or_state_change() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(EngineConfig::default(), dir.path()).unwrap();
    service.start_replay().unwrap();
    let state = service.state();
    assert_eq!(service.status().warning, None);
    let retry = service.handle_pipeline_event(PipelineEvent::Warning("mic".into()));
    assert!(retry.is_none());
    assert_eq!(service.state(), state);
    assert_eq!(service.status().warning.as_deref(), Some("mic"));
    assert_eq!(service.status().last_error, None);
    service.reset_stream();
    assert_eq!(service.status().warning, None);
}
