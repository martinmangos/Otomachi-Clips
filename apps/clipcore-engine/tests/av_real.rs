//! Real A/V pipeline (ADR-012): WGC (monitor 0) + Media Foundation H.264 +
//! WASAPI loopback + AAC-LC -> engine service -> `.mp4` with two tracks.
//! Skips when WGC, an encoder MFT or the audio device is unavailable, or when
//! ffprobe/ffmpeg are not in PATH.
//!
//! `CLIPCORE_IT_SECS` overrides the capture duration (default 3 s).
#![cfg(windows)]

use std::process::Command;
use std::time::{Duration, Instant};

use clipcore_common::EngineConfig;
use clipcore_engine::pipeline::{
    PipelineConfig, PipelineEvent, parse_source, resolve_source, spawn_pipeline,
};
use clipcore_engine::service::EngineService;

fn tool_available(name: &str) -> bool {
    Command::new(name)
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Duration in seconds of the first stream selected by `selector` ("v:0" / "a:0").
fn stream_duration(path: &std::path::Path, selector: &str) -> f64 {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            selector,
            "-show_entries",
            "stream=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("no duration for {selector}"))
}

#[tokio::test]
async fn real_pipeline_saves_h264_and_aac_in_sync() {
    if !tool_available("ffprobe") || !tool_available("ffmpeg") {
        eprintln!("SKIP: ffprobe/ffmpeg not found in PATH");
        return;
    }
    let secs: u64 = std::env::var("CLIPCORE_IT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);

    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = 10;
    let (fps, bitrate_kbps) = (config.target_fps, config.target_bitrate_kbps);
    let mut service = EngineService::new(config, dir.path()).unwrap();
    service.set_real_pipeline("monitor:0");
    service.start_replay().unwrap();

    let source = resolve_source(parse_source("monitor:0").unwrap()).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(512);
    let mut handle = spawn_pipeline(
        PipelineConfig {
            source,
            fps,
            bitrate_kbps,
            audio: true,
            mic_enabled: false,
            mic_device_id: None,
            output_resolution: clipcore_common::OutputResolution::Native,
            allow_software_encoder: false,
            codec: clipcore_common::Codec::H264,
        },
        tx,
        1,
    );

    let deadline = Instant::now() + Duration::from_secs(secs);
    let (mut video_packets, mut audio_packets, mut audio_stream) = (0u64, 0u64, false);
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let next = async { rx.recv().await.map(|(_, event)| event) };
        match tokio::time::timeout(remaining, next).await {
            Ok(Some(PipelineEvent::Fatal(message))) => {
                handle.stop();
                if video_packets == 0 {
                    eprintln!("SKIP: real pipeline unavailable: {message}");
                    return;
                }
                panic!("pipeline failed after {video_packets} packets: {message}");
            }
            Ok(Some(event)) => {
                match &event {
                    PipelineEvent::Packet(_) => video_packets += 1,
                    PipelineEvent::AudioStream(_) => audio_stream = true,
                    PipelineEvent::Audio(_) => audio_packets += 1,
                    PipelineEvent::Stream(_)
                    | PipelineEvent::Warning(_)
                    | PipelineEvent::Fatal(_) => {}
                }
                service.handle_pipeline_event(event);
            }
            Ok(None) | Err(_) => break,
        }
    }
    handle.stop();
    // Events queued (and the audio drained at shutdown) before the thread stopped.
    while let Ok((_, event)) = rx.try_recv() {
        match &event {
            PipelineEvent::Packet(_) => video_packets += 1,
            PipelineEvent::AudioStream(_) => audio_stream = true,
            PipelineEvent::Audio(_) => audio_packets += 1,
            PipelineEvent::Stream(_) | PipelineEvent::Warning(_) | PipelineEvent::Fatal(_) => {}
        }
        service.handle_pipeline_event(event);
    }
    eprintln!(
        "events: video packets {video_packets}, audio packets {audio_packets}, audio stream {audio_stream}"
    );
    assert!(video_packets > 0, "no video packets");
    if !audio_stream {
        eprintln!("SKIP: no audio stream (no loopback device or AAC MFT)");
        return;
    }
    assert!(
        audio_packets > 0,
        "audio stream started but no AAC frames arrived"
    );

    let saved = service.save_replay("av", secs as u32).await.unwrap();
    assert_eq!(saved.path.extension().and_then(|e| e.to_str()), Some("mp4"));

    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type,codec_name,sample_rate,channels",
            "-of",
            "compact",
        ])
        .arg(&saved.path)
        .output()
        .unwrap();
    let streams = String::from_utf8_lossy(&probe.stdout);
    eprintln!("ffprobe streams: {}", streams.trim());
    assert!(probe.status.success(), "ffprobe failed");
    assert!(
        streams.contains("codec_name=h264"),
        "no H.264 stream: {streams}"
    );
    assert!(
        streams.contains("codec_name=aac"),
        "no AAC stream: {streams}"
    );
    assert_eq!(streams.matches("codec_type=").count(), 2, "{streams}");

    let dv = stream_duration(&saved.path, "v:0");
    let da = stream_duration(&saved.path, "a:0");
    let diff_ms = (dv - da).abs() * 1000.0;
    eprintln!("A/V: video {dv:.3} s, audio {da:.3} s, |diff| {diff_ms:.1} ms");
    assert!(diff_ms < 150.0, "A/V out of sync by {diff_ms:.1} ms");

    let decode = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&saved.path)
        .args(["-f", "null", "-"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&decode.stderr);
    assert!(decode.status.success(), "ffmpeg failed: {stderr}");
    assert!(stderr.trim().is_empty(), "ffmpeg reported: {stderr}");
}
