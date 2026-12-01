use super::*;

#[tokio::test]
async fn service_lifecycle_and_save() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = 5;
    config.target_fps = 30;

    let mut service = EngineService::new(config, dir.path()).unwrap();
    assert_eq!(service.state(), EngineState::Stopped);
    assert!(!service.status().is_recording);

    service.start_replay().unwrap();
    assert_eq!(service.state(), EngineState::Capturing);
    assert!(service.status().is_recording);

    for _ in 0..10 {
        service.record_tick();
    }
    assert!(service.status().buffer_usage_percent > 0.0);

    let saved = service.save_replay("test clip", 5).await.unwrap();
    assert!(saved.path.exists());
    assert_eq!(saved.packet_count, 10);

    let clips = service.storage().list_clips().await.unwrap();
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0].id, saved.id);
    assert_eq!(clips[0].resolution, "1920x1080");

    service.stop_capture().unwrap();
    assert_eq!(service.state(), EngineState::Ready);
    assert!(!service.status().is_recording);
}

#[tokio::test]
async fn reconfigure_validates_and_updates() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(EngineConfig::default(), dir.path()).unwrap();

    assert!(service.reconfigure(144, 20_000, None).is_ok());
    assert_eq!(service.status().fps, 144);
    assert_eq!(service.status().bitrate_kbps, 20_000);

    assert!(service.reconfigure(0, 20_000, None).is_err());
    assert!(service.reconfigure(60, 10, None).is_err());
}

/// (source_id, fps, bitrate_kbps, codec) of every accepted restart.
type Calls = std::sync::Arc<std::sync::Mutex<Vec<(String, u32, u32, Codec)>>>;

/// Set while the `process:` source has no window on screen.
type Away = std::sync::Arc<std::sync::atomic::AtomicBool>;

struct FakeRunner {
    calls: Calls,
    away: Away,
    generation: u64,
    fail_source: Option<String>,
    fail_bitrate: Option<u32>,
    paused: bool,
    /// Last value given to `set_audio`.
    audio: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl CaptureRunner for FakeRunner {
    fn restart(
        &mut self,
        source_id: &str,
        fps: u32,
        bitrate_kbps: u32,
        codec: Codec,
    ) -> Result<(), OtomachiError> {
        if source_id.starts_with("process:") && self.away.load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(OtomachiError::Device(
                "no visible window for process game.exe".into(),
            ));
        }
        if self.fail_source.as_deref() == Some(source_id) || self.fail_bitrate == Some(bitrate_kbps)
        {
            return Err(OtomachiError::Capture(format!("refused {source_id}")));
        }
        self.calls
            .lock()
            .unwrap()
            .push((source_id.to_string(), fps, bitrate_kbps, codec));
        self.generation += 1;
        Ok(())
    }
    fn is_away(&self, source_id: &str) -> bool {
        source_id.starts_with("process:") && self.away.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn generation(&self) -> u64 {
        self.generation
    }
    fn stop(&mut self) {}
    fn pause(&mut self) {
        self.paused = true;
    }
    fn resume(&mut self) {
        self.paused = false;
    }
    fn is_paused(&self) -> bool {
        self.paused
    }
    fn set_audio(&mut self, enabled: bool) {
        self.audio
            .store(enabled, std::sync::atomic::Ordering::SeqCst);
    }
}

fn fake_runner(
    calls: &Calls,
    fail_source: Option<&str>,
    fail_bitrate: Option<u32>,
) -> Box<FakeRunner> {
    Box::new(FakeRunner {
        calls: calls.clone(),
        away: Away::default(),
        generation: 0,
        fail_source: fail_source.map(str::to_string),
        fail_bitrate,
        paused: false,
        audio: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
    })
}

#[test]
fn capture_runner_pauses_in_ready_and_resumes_in_capturing() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(EngineConfig::default(), dir.path()).unwrap();
    let calls = Calls::default();
    let runner = fake_runner(&calls, None, None);
    service.attach_capture_runner(runner);
    assert!(
        service.is_capture_paused(),
        "runner should start paused in Stopped state"
    );

    service.start_replay().unwrap();
    assert!(
        !service.is_capture_paused(),
        "runner should unpause in Capturing state"
    );

    service.stop_capture().unwrap();
    assert!(
        service.is_capture_paused(),
        "runner should pause in Ready state"
    );

    service.start_replay().unwrap();
    assert!(
        !service.is_capture_paused(),
        "runner should unpause when resuming capture"
    );
}

#[test]
fn resume_clears_buffer_but_pause_keeps_it() {
    use otomachi_encoder::EncodedPacket;

    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.attach_capture_runner(fake_runner(&calls, None, None));
    service.start_replay().unwrap();
    service.handle_pipeline_event(PipelineEvent::Packet(EncodedPacket {
        pts_ns: 5_000_000_000,
        duration: Duration::from_millis(33),
        data: vec![0, 0, 0, 1, 0x65],
        is_keyframe: true,
    }));
    assert!(service.status().buffer_usage_percent > 0.0);

    service.stop_capture().unwrap();
    assert!(
        service.status().buffer_usage_percent > 0.0,
        "kept while paused"
    );

    service.start_replay().unwrap();
    assert_eq!(
        service.status().buffer_usage_percent,
        0.0,
        "cleared on resume"
    );
}

fn small_config() -> EngineConfig {
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = 5;
    config.target_fps = 30;
    config
}

#[test]
fn set_source_simulated_validates_and_clears_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.start_replay().unwrap();
    for _ in 0..10 {
        service.record_tick();
    }
    assert!(service.status().buffer_usage_percent > 0.0);

    service.set_source("window:desktop").unwrap();
    assert_eq!(service.ipc_config().capture_source_id, "window:desktop");
    assert_eq!(service.status().buffer_usage_percent, 0.0);
    assert_eq!(service.active_source().source_id, "window:desktop");

    assert!(service.set_source("monitor:9").is_err());
    assert!(service.set_source("   ").is_err());
    assert_eq!(service.active_source().source_id, "window:desktop");
}

#[test]
fn set_source_real_restarts_and_keeps_previous_on_error() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.attach_capture_runner(fake_runner(&calls, Some("window:99"), None));

    service.set_source("monitor:1").unwrap();
    assert_eq!(
        calls.lock().unwrap().as_slice(),
        &[("monitor:1".to_string(), 30, 16_000, Codec::H264)]
    );
    assert_eq!(service.capture_generation(), 1);
    assert_eq!(service.ipc_config().capture_source_id, "monitor:1");

    assert!(service.set_source("window:99").is_err());
    assert_eq!(service.ipc_config().capture_source_id, "monitor:1");
    assert_eq!(service.capture_generation(), 1);
}

fn fake_encoders() -> Vec<EncoderEntry> {
    let entry = |codec: &str, hardware| EncoderEntry {
        codec: codec.to_string(),
        name: format!("fake {codec}"),
        hardware,
        status: EncoderStatus::Untested,
        fps_1080p: None,
    };
    // HEVC: hardware. AV1: software only (must not be accepted). H.264: CPU only.
    vec![
        entry("h264", false),
        entry("hevc", true),
        entry("av1", false),
    ]
}

#[test]
fn codec_change_restarts_pipeline_with_new_codec_and_rejects_bad_ones() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.attach_capture_runner(fake_runner(&calls, None, None));
    service.list_encoders = fake_encoders;
    service.set_source("monitor:0").unwrap();
    service.start_replay().unwrap();
    assert_eq!(service.config().video_codec, Codec::H264);

    service.reconfigure(30, 16_000, Some("hevc")).unwrap();
    assert_eq!(calls.lock().unwrap().last().unwrap().3, Codec::Hevc);
    assert_eq!(service.config().video_codec, Codec::Hevc);
    assert_eq!(service.state(), EngineState::Capturing);
    assert_eq!(
        service.status().buffer_usage_percent,
        0.0,
        "buffers cleared"
    );

    // A later reconfigure without codec keeps HEVC, also across a recovery restart.
    service.reconfigure(60, 8_000, None).unwrap();
    assert_eq!(calls.lock().unwrap().last().unwrap().3, Codec::Hevc);
    service.set_source("monitor:1").unwrap();
    assert_eq!(calls.lock().unwrap().last().unwrap().3, Codec::Hevc);

    // Rejected: unknown name, codec without hardware encoder. Nothing restarts.
    let restarts = calls.lock().unwrap().len();
    assert!(matches!(
        service.reconfigure(60, 8_000, Some("vp9")),
        Err(OtomachiError::Unsupported(m)) if m.contains("vp9")
    ));
    assert!(matches!(
        service.reconfigure(60, 8_000, Some("av1")),
        Err(OtomachiError::Unsupported(m)) if m.contains("no hardware av1")
    ));
    assert_eq!(calls.lock().unwrap().len(), restarts);
    assert_eq!(service.config().video_codec, Codec::Hevc);
    assert_eq!(service.state(), EngineState::Capturing);

    // H.264 is always allowed (CPU fallback rule lives in the pipeline).
    service.reconfigure(60, 8_000, Some("h264")).unwrap();
    assert_eq!(service.config().video_codec, Codec::H264);
}

#[test]
fn reconfigure_restarts_real_pipeline_and_keeps_state_on_error() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Calls::default();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.attach_capture_runner(fake_runner(&calls, None, Some(1_234)));
    service.set_source("monitor:0").unwrap();
    service.start_replay().unwrap();

    service.reconfigure(60, 8_000, None).unwrap();
    assert_eq!(
        calls.lock().unwrap().last().unwrap(),
        &("monitor:0".to_string(), 60, 8_000, Codec::H264)
    );
    assert_eq!(service.status().fps, 60);
    assert_eq!(service.state(), EngineState::Capturing);

    // Refused restart: settings unchanged, still capturing.
    assert!(service.reconfigure(30, 1_234, None).is_err());
    assert_eq!(service.status().fps, 60);
    assert_eq!(service.status().bitrate_kbps, 8_000);
    assert_eq!(service.state(), EngineState::Capturing);
}

fn stream_event() -> PipelineEvent {
    PipelineEvent::Stream(crate::pipeline::StreamInfo {
        width: 640,
        height: 360,
        codec: otomachi_common::Codec::H264,
        codec_config: None,
        backend: "test".into(),
        hardware: true,
    })
}

fn fatal(msg: &str) -> PipelineEvent {
    PipelineEvent::Fatal(msg.into())
}

/// Real-pipeline service on a fake runner, source set, optionally recording.
fn recovery_service(dir: &Path, calls: &Calls, capturing: bool) -> EngineService {
    let mut service = EngineService::new(small_config(), dir).unwrap();
    service.attach_capture_runner(fake_runner(calls, None, None));
    service.set_source("monitor:0").unwrap();
    service.start_replay().unwrap();
    if !capturing {
        service.stop_capture().unwrap();
    }
    service.handle_pipeline_event(stream_event());
    service
}

// ---- ADR-022: settings surface ----

fn patch() -> SettingsPatch {
    SettingsPatch::default()
}

/// Hotkey owner that records registrations; `taken` combos are refused.
struct FakeHotkey {
    active: Option<String>,
    taken: Vec<String>,
}

impl HotkeyBinding for FakeHotkey {
    fn rebind(&mut self, combo: &str) -> Result<(), HotkeyError> {
        if self.taken.iter().any(|t| t == combo) {
            return Err(HotkeyError::Register {
                combo: combo.to_string(),
                reason: "taken".to_string(),
            });
        }
        self.active = Some(combo.to_string());
        Ok(())
    }
    fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }
}

fn fake_hotkey(active: &str, taken: &[&str]) -> Box<FakeHotkey> {
    Box::new(FakeHotkey {
        active: Some(active.to_string()),
        taken: taken.iter().map(|t| t.to_string()).collect(),
    })
}

fn fake_devices() -> Vec<AudioDeviceEntry> {
    let entry = |id: &str, kind: &str, is_default| AudioDeviceEntry {
        id: id.to_string(),
        name: format!("dev {id}"),
        is_default,
        kind: kind.to_string(),
    };
    vec![
        entry("r1", "render", true),
        entry("m1", "capture", true),
        entry("m2", "capture", false),
    ]
}

fn pkt(pts: i64, key: bool, data: Vec<u8>) -> CompressedPacket {
    CompressedPacket::new(Instant::now(), pts, Duration::from_millis(33), data, key)
}

mod away;
mod encoders;
mod files;
mod preferences;
mod recovery;
mod replay;
mod settings;
