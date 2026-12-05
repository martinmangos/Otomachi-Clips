use super::*;

#[tokio::test]
async fn an_export_survives_capture_and_a_source_reset() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(EngineConfig::default(), dir.path()).unwrap();
    service.start_replay().unwrap();
    service.record_tick();
    let job = service.prepare_export("snapshot", Some(5)).unwrap();
    assert_eq!(service.reported_state(), EngineState::Saving);
    assert!(service.is_recording());
    service.record_tick();
    assert_eq!(service.replay.len(), 2);
    let retained = job.video[0].data.as_ptr();
    service.set_source("primary").unwrap();
    assert!(service.replay.is_empty());
    assert_eq!(job.video[0].data.as_ptr(), retained);
    let result = job.execute().await;
    service.finish_export("ui", &result);
    let saved = result.unwrap();
    assert_eq!(saved.packet_count, 1);
    assert!(saved.path.is_file());
    assert_eq!(service.clips_saved, 1);
    assert!(service.active_export.is_none());
    assert_eq!(service.reported_state(), EngineState::Capturing);
}
