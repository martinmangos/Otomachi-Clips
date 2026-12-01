//! Changing settings while the program being recorded has no window on screen
//! (closed, or minimized): the change must apply, and recording wait for it.

use std::sync::atomic::Ordering;

use super::*;

const GAME: &str = "process:game.exe";

/// Recording the game, with a switch that takes its window away.
fn recording_a_game(dir: &Path, calls: &Calls) -> (EngineService, Away) {
    let runner = fake_runner(calls, None, None);
    let away = runner.away.clone();
    let mut service = EngineService::new(small_config(), dir).unwrap();
    service.attach_capture_runner(runner);
    service.set_source(GAME).unwrap();
    service.start_replay().unwrap();
    service.handle_pipeline_event(stream_event());
    (service, away)
}

fn lighter() -> SettingsPatch {
    SettingsPatch {
        quality_preset: Some("rendimiento".into()),
        ..SettingsPatch::default()
    }
}

#[test]
fn a_setting_changes_while_the_program_is_away_and_applies_when_it_is_back() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let (mut service, away) = recording_a_game(dir.path(), &calls);
    away.store(true, Ordering::SeqCst);

    service.update_settings(&lighter()).unwrap();

    assert_eq!(service.config().target_fps, 30);
    assert_eq!(service.config().quality_preset, "rendimiento");
    assert_eq!(service.config().capture_source_id, GAME);
    assert_eq!(service.state(), EngineState::Recovering);
    let why = service.status().last_error.expect("says what it waits for");
    assert!(why.contains("game.exe"), "{why}");
    let retry = service.take_pending_retry().expect("someone must retry");
    assert!(retry.delay <= DYNAMIC_RETRY_DELAY);
    assert!(service.take_pending_retry().is_none());

    // Still away: it goes on waiting. Back: recorded with the new settings.
    let again = service.retry_recovery(retry.token).expect("keeps waiting");
    away.store(false, Ordering::SeqCst);
    service.retry_recovery(again.token);
    service.handle_pipeline_event(stream_event());
    assert_eq!(service.state(), EngineState::Capturing);
    assert!(!service.is_capture_paused());
    let (source, fps, ..) = calls.lock().unwrap().last().unwrap().clone();
    assert_eq!((source.as_str(), fps), (GAME, 30));
}

#[test]
fn changing_again_while_already_waiting_keeps_the_same_wait() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let (mut service, away) = recording_a_game(dir.path(), &calls);
    away.store(true, Ordering::SeqCst);
    // The window closed: the capture failed and recovery is waiting.
    let retry = service
        .handle_pipeline_event(fatal("capture item closed"))
        .unwrap();

    service.update_settings(&lighter()).unwrap();

    assert_eq!(service.config().target_fps, 30);
    assert_eq!(service.state(), EngineState::Recovering);
    assert!(service.take_pending_retry().is_none(), "one wait is enough");
    away.store(false, Ordering::SeqCst);
    service.retry_recovery(retry.token);
    service.handle_pipeline_event(stream_event());
    assert_eq!(service.state(), EngineState::Capturing);
    assert_eq!(calls.lock().unwrap().last().unwrap().1, 30);
}

#[test]
fn with_recording_off_the_wait_ends_with_it_still_off() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let (mut service, away) = recording_a_game(dir.path(), &calls);
    service.stop_capture().unwrap();
    away.store(true, Ordering::SeqCst);

    service.update_settings(&lighter()).unwrap();

    let retry = service.take_pending_retry().expect("someone must retry");
    away.store(false, Ordering::SeqCst);
    service.retry_recovery(retry.token);
    service.handle_pipeline_event(stream_event());
    assert_eq!(service.state(), EngineState::Ready);
    assert!(service.is_capture_paused());
}

#[test]
fn a_failure_that_is_not_the_program_being_away_still_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    // 8000 kbit/s is what "rendimiento" asks for: this runner refuses it.
    service.attach_capture_runner(fake_runner(&calls, None, Some(8_000)));
    service.set_source(GAME).unwrap();
    service.start_replay().unwrap();

    assert!(service.update_settings(&lighter()).is_err());

    assert_ne!(service.config().quality_preset, "rendimiento");
    assert_eq!(service.state(), EngineState::Capturing);
    assert!(service.take_pending_retry().is_none());
}
