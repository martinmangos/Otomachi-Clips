//! The buffered window: pipeline events, streams and audio.

use super::*;

#[test]
fn power_resume_restores_only_capture_that_was_still_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.start_replay().unwrap();
    service.record_tick();
    service.suspend_capture();
    assert!(!service.is_recording());
    assert_eq!(service.replay.len(), 1);
    service.resume_after_suspend();
    assert!(service.is_recording());
    service.suspend_capture();
    service.set_replay_enabled(false);
    service.resume_after_suspend();
    assert!(!service.is_recording());
}

pub(super) fn described(config: u8, width: u32) -> PipelineEvent {
    PipelineEvent::Stream(crate::pipeline::StreamInfo {
        width,
        height: 360,
        codec: Codec::H264,
        codec_config: Some(vec![config]),
        backend: "test".into(),
        hardware: true,
    })
}

/// `frames` packets of one second each; the first is a keyframe.
pub(super) fn record(service: &mut EngineService, tag: u8, frames: i64) {
    for i in 0..frames {
        service.handle_pipeline_event(PipelineEvent::Packet(otomachi_encoder::EncodedPacket {
            pts_ns: i * 1_000_000_000,
            duration: Duration::from_secs(1),
            data: vec![tag],
            is_keyframe: i == 0,
        }));
    }
}

pub(super) fn saved_window(service: &mut EngineService) -> (Vec<u8>, Option<Vec<u8>>, u32) {
    let end = Timestamp::now();
    let start = end.saturating_sub(Timestamp::from_nanos(60_000_000_000));
    let (packets, stream) = service.clip_window(start, end).unwrap();
    let stream = stream.expect("description");
    (
        packets.iter().map(|p| p.data[0]).collect(),
        stream.codec_config.clone(),
        stream.resolution.0,
    )
}

#[test]
pub(super) fn a_changed_stream_never_relabels_buffered_packets() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.start_replay().unwrap();
    service.handle_pipeline_event(described(1, 640));
    record(&mut service, b'a', 5);
    // The same description again keeps the window.
    service.handle_pipeline_event(described(1, 640));
    record(&mut service, b'a', 1);

    // New parameter sets, same size: the old packets keep theirs.
    service.handle_pipeline_event(described(2, 640));
    record(&mut service, b'b', 2);
    let (data, config, _) = saved_window(&mut service);
    assert_eq!(data, vec![b'a'; 6], "the longer window is still savable");
    assert_eq!(config, Some(vec![1]));

    // Once the new stream holds more video, it is the one saved.
    record(&mut service, b'b', 6);
    let (data, config, _) = saved_window(&mut service);
    assert!(data.iter().all(|&d| d == b'b'), "{data:?}");
    assert_eq!(config, Some(vec![2]));

    // A new resolution retires the window the same way.
    service.handle_pipeline_event(described(3, 1280));
    record(&mut service, b'c', 1);
    let (data, config, width) = saved_window(&mut service);
    assert!(data.iter().all(|&d| d == b'b'));
    assert_eq!((config, width), (Some(vec![2]), 640));
}

#[test]
fn a_paused_replay_releases_old_video_audio_and_retired_stream_without_saving() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.start_replay().unwrap();
    service.handle_pipeline_event(described(1, 640));
    record(&mut service, b'a', 2);
    service.handle_pipeline_event(described(2, 1280));
    record(&mut service, b'b', 2);
    service.audio_replay.append(video_at(0)).unwrap();
    service.stop_capture().unwrap();
    assert!(service.retired.is_some());
    assert!(!service.replay.is_empty());
    assert!(!service.audio_replay.is_empty());

    let future = Timestamp::now() + Timestamp::from_nanos(61_000_000_000);
    service.expire_replay(future);

    assert!(service.retired.is_none());
    assert!(service.replay.is_empty());
    assert!(service.audio_replay.is_empty());
    assert_eq!(service.replay.total_bytes(), 0);
    assert_eq!(service.audio_replay.total_bytes(), 0);
}

#[test]
pub(super) fn status_reports_active_stream_codec() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    assert_eq!(service.status().codec, None);
    service.handle_pipeline_event(PipelineEvent::Stream(crate::pipeline::StreamInfo {
        width: 640,
        height: 360,
        codec: Codec::Hevc,
        codec_config: None,
        backend: "test".into(),
        hardware: true,
    }));
    assert_eq!(service.status().codec.as_deref(), Some("hevc"));
}

#[test]
pub(super) fn active_source_reports_stream_resolution() {
    use otomachi_encoder::EncodedPacket;

    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(small_config(), dir.path()).unwrap();
    service.set_real_pipeline("monitor:0");
    assert_eq!(
        service.active_source(),
        ActiveSource {
            source_id: "monitor:0".into(),
            width: 0,
            height: 0
        }
    );

    service.handle_pipeline_event(PipelineEvent::Stream(crate::pipeline::StreamInfo {
        width: 1280,
        height: 720,
        codec: otomachi_common::Codec::H264,
        codec_config: None,
        backend: "test".into(),
        hardware: true,
    }));
    let status = service.status();
    assert_eq!(status.encoder.as_deref(), Some("test"));
    assert_eq!(status.encoder_hardware, Some(true));
    assert_eq!(
        (
            service.active_source().width,
            service.active_source().height
        ),
        (1280, 720)
    );

    // Packets of the old stream must not survive a source switch.
    service.start_replay().unwrap();
    service.handle_pipeline_event(PipelineEvent::Packet(EncodedPacket {
        pts_ns: 0,
        duration: Duration::from_millis(33),
        data: vec![0, 0, 0, 1, 0x65],
        is_keyframe: true,
    }));
    assert!(service.status().buffer_usage_percent > 0.0);
    service.set_source("window:desktop").unwrap();
    assert_eq!(service.status().buffer_usage_percent, 0.0);
    assert_eq!(service.active_source().width, 0);
}

/// Minimal but parseable SPS (Main, level 3.0) and PPS.
pub(super) const TEST_SPS: [u8; 8] = [0x67, 0x4D, 0x40, 0x1E, 0x9A, 0x66, 0x02, 0x80];

pub(super) const TEST_PPS: [u8; 4] = [0x68, 0xEE, 0x3C, 0x80];

#[tokio::test]
pub(super) async fn pipeline_events_feed_buffer_and_fail_state() {
    use otomachi_encoder::EncodedPacket;

    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = 5;
    config.target_fps = 30;
    let mut service = EngineService::new(config, dir.path()).unwrap();
    service.set_real_pipeline("monitor:0");

    let packet = |pts: i64, key: bool| {
        PipelineEvent::Packet(EncodedPacket {
            pts_ns: pts,
            duration: Duration::from_millis(33),
            data: vec![0, 0, 0, 1, 0x65, 1, 2, 3],
            is_keyframe: key,
        })
    };

    // Not recording: ignored.
    service.handle_pipeline_event(packet(0, true));
    assert_eq!(service.status().buffer_usage_percent, 0.0);

    let mut codec_config = vec![0, 0, 0, 1];
    codec_config.extend_from_slice(&TEST_SPS);
    codec_config.extend_from_slice(&[0, 0, 0, 1]);
    codec_config.extend_from_slice(&TEST_PPS);

    service.start_replay().unwrap();
    service.handle_pipeline_event(PipelineEvent::Stream(crate::pipeline::StreamInfo {
        width: 640,
        height: 360,
        codec: otomachi_common::Codec::H264,
        codec_config: Some(codec_config),
        backend: "test".into(),
        hardware: true,
    }));
    service.handle_pipeline_event(packet(0, false));
    service.handle_pipeline_event(packet(33_000_000, true));
    service.handle_pipeline_event(packet(66_000_000, false));

    let saved = service.save_replay("real", 5).await.unwrap();
    // The leading non-keyframe is trimmed away.
    assert_eq!(saved.packet_count, 2);
    // Real pipeline: the returned path is the MP4, with the .clip next to it.
    assert_eq!(saved.path.extension().and_then(|e| e.to_str()), Some("mp4"));
    let mp4 = std::fs::read(&saved.path).unwrap();
    assert_eq!(&mp4[4..8], b"ftyp");
    assert!(saved.path.with_extension("clip").exists());
    assert!(!saved.path.with_extension("h264").exists());
    let clips = service.storage().list_clips().await.unwrap();
    assert_eq!(clips[0].resolution, "640x360");
    assert_eq!(clips[0].file_path, saved.path.to_string_lossy());

    service.handle_pipeline_event(PipelineEvent::Fatal("boom".into()));
    assert_eq!(service.state(), EngineState::Failed);
    assert_eq!(service.status().last_error.as_deref(), Some("boom"));
}

pub(super) fn has_bytes(data: &[u8], needle: &[u8]) -> bool {
    data.windows(needle.len()).any(|w| w == needle)
}

/// Video packet for the audio tests: 33 ms long, data irrelevant to the window.
pub(super) fn video_at(pts: i64) -> CompressedPacket {
    CompressedPacket::new(
        Instant::now(),
        pts,
        Duration::from_millis(33),
        vec![0, 0, 0, 1, 0x41, 1],
        false,
    )
}

#[tokio::test]
pub(super) async fn audio_window_selects_frames_by_pts_and_needs_an_audio_stream() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = 5;
    let mut service = EngineService::new(config, dir.path()).unwrap();
    service.set_real_pipeline("monitor:0");
    service.start_replay().unwrap();

    let frame = |pts: i64| {
        PipelineEvent::Audio(otomachi_encoder::EncodedAudioPacket {
            pts_ns: pts,
            duration: Duration::from_nanos(21_333_333),
            data: vec![0x21, 1, 2],
        })
    };
    // Frames every 21.333 ms from -40 ms, i.e. some before the clip starts.
    let mut pts = -40_000_000i64;
    for _ in 0..30 {
        service.handle_pipeline_event(frame(pts));
        pts += 21_333_333;
    }

    // Without an AudioStream event the clip has no audio at all.
    let video = [video_at(0), video_at(33_000_000)];
    assert!(service.audio_window(&video).is_empty());

    service.handle_pipeline_event(PipelineEvent::AudioStream(
        crate::pipeline::AudioStreamInfo {
            sample_rate: 48_000,
            channels: 2,
            audio_specific_config: vec![0x11, 0x90],
            average_bitrate: 160_000,
        },
    ));
    // The video span is [0, 66 ms): frames k = 2, 3, 4 of -40 ms + k * 21.333333 ms.
    let window = service.audio_window(&video);
    let pts: Vec<i64> = window.iter().map(|p| p.pts).collect();
    assert_eq!(pts, vec![2_666_666, 23_999_999, 45_333_332]);
    assert!(
        window.iter().all(|p| p.is_keyframe),
        "AAC frames are sync samples"
    );
}

#[tokio::test]
pub(super) async fn av_window_drops_video_tail_past_the_last_audio_frame() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = 5;
    let mut service = EngineService::new(config, dir.path()).unwrap();
    service.set_real_pipeline("monitor:0");
    service.start_replay().unwrap();
    service.handle_pipeline_event(PipelineEvent::AudioStream(
        crate::pipeline::AudioStreamInfo {
            sample_rate: 48_000,
            channels: 2,
            audio_specific_config: vec![0x11, 0x90],
            average_bitrate: 160_000,
        },
    ));
    // Audio lags: frames cover [0, 106.7 ms) while video covers [0, 330 ms).
    for k in 0..5i64 {
        service.handle_pipeline_event(PipelineEvent::Audio(otomachi_encoder::EncodedAudioPacket {
            pts_ns: k * 21_333_333,
            duration: Duration::from_nanos(21_333_333),
            data: vec![0x21, 1],
        }));
    }
    let video: Vec<_> = (0..10).map(|k| video_at(k * 33_000_000)).collect();
    let (kept, audio) = service.av_window(&video);
    // Frames whose midpoint is before the audio end are kept: 0, 33, 66 (ends 99 ms).
    assert_eq!(kept.len(), 3, "video tail trimmed to the audio end");
    assert_eq!(audio.len(), 5);
    let video_end = kept.last().unwrap().pts + 33_000_000;
    let audio_end = audio.last().unwrap().pts + 21_333_333;
    assert!(
        (video_end - audio_end).abs() <= 21_333_333,
        "A/V ends within one AAC frame"
    );
}

#[test]
pub(super) fn write_mp4_file_adds_the_audio_track_when_given() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("av.mp4");
    let mut codec_config = vec![0, 0, 0, 1];
    codec_config.extend_from_slice(&TEST_SPS);
    codec_config.extend_from_slice(&[0, 0, 0, 1]);
    codec_config.extend_from_slice(&TEST_PPS);
    let video = vec![
        pkt(0, true, vec![0, 0, 0, 1, 0x65, 1, 2, 3]),
        pkt(33_000_000, false, vec![0, 0, 0, 1, 0x41, 4, 5]),
    ];
    let audio: Vec<CompressedPacket> = (0..3)
        .map(|i| {
            CompressedPacket::new(
                Instant::now(),
                i * 21_333_333,
                Duration::from_nanos(21_333_333),
                vec![0x21, i as u8],
                true,
            )
        })
        .collect();
    let config = AudioTrackConfig {
        sample_rate: 48_000,
        channels: 2,
        audio_specific_config: vec![0x11, 0x90],
        average_bitrate: 160_000,
    };
    write_mp4_file(
        &path,
        640,
        360,
        Codec::H264,
        &codec_config,
        &video,
        Some((&config, &audio)),
    )
    .unwrap();
    let mp4 = std::fs::read(&path).unwrap();
    assert!(has_bytes(&mp4, b"soun"), "audio handler missing");
    assert!(has_bytes(&mp4, b"mp4a"), "mp4a sample entry missing");

    // Without audio the same call writes a video-only file.
    let video_only = dir.path().join("v.mp4");
    write_mp4_file(
        &video_only,
        640,
        360,
        Codec::H264,
        &codec_config,
        &video,
        None,
    )
    .unwrap();
    let mp4 = std::fs::read(&video_only).unwrap();
    assert!(!has_bytes(&mp4, b"soun"));
}
