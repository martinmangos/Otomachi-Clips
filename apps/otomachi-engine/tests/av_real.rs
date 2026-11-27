//! Real A/V pipeline (ADR-012): WGC (monitor 0) + Media Foundation H.264 +
//! WASAPI loopback + AAC-LC -> engine service -> `.mp4` with two tracks.
//! Skips when WGC, an encoder MFT or the audio device is unavailable, or when
//! ffprobe/ffmpeg are not in PATH.
//!
//! `OTOMACHI_IT_SECS` overrides the capture duration (default 3 s) and
//! `OTOMACHI_IT_FPS` the target frame rate (default: config default) and
//! `OTOMACHI_IT_SAVE_SECS` the length requested from the buffer (default: the
//! capture duration; use capture >= save + 2 to also check the exact length).
#![cfg(windows)]

use std::process::Command;
use std::time::{Duration, Instant};

use otomachi_common::EngineConfig;
use otomachi_engine::pipeline::{
    PipelineConfig, PipelineEvent, parse_source, resolve_source, spawn_pipeline,
};
use otomachi_engine::service::EngineService;

fn tool_available(name: &str) -> bool {
    Command::new(name)
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// `(start_time, duration)` in seconds of the stream selected by `selector` ("v:0" / "a:0").
fn stream_times(path: &std::path::Path, selector: &str) -> (f64, f64) {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            selector,
            "-show_entries",
            "stream=start_time,duration",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut it = text.trim().split(',').map(|v| v.parse::<f64>());
    match (it.next(), it.next()) {
        (Some(Ok(start)), Some(Ok(dur))) => (start, dur),
        _ => panic!("no start/duration for {selector}: {text:?}"),
    }
}

#[tokio::test]
async fn real_pipeline_saves_h264_and_aac_in_sync() {
    if !tool_available("ffprobe") || !tool_available("ffmpeg") {
        eprintln!("SKIP: ffprobe/ffmpeg not found in PATH");
        return;
    }
    let secs: u64 = std::env::var("OTOMACHI_IT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);

    let save_secs: u32 = std::env::var("OTOMACHI_IT_SAVE_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(secs as u32);

    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = (secs as u32).max(save_secs).max(10);
    if let Some(fps) = std::env::var("OTOMACHI_IT_FPS")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        config.target_fps = fps;
    }
    let (fps, bitrate_kbps) = (config.target_fps, config.target_bitrate_kbps);
    let mut service = EngineService::new(config, dir.path()).unwrap();
    service.set_real_pipeline("monitor:0");
    service.start_replay().unwrap();

    let Ok(source) = resolve_source(parse_source("monitor:0").unwrap()) else {
        eprintln!("SKIP: monitor:0 unavailable");
        return;
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(512);
    let mut handle = spawn_pipeline(
        PipelineConfig {
            source,
            fps,
            bitrate_kbps,
            audio: true,
            mic_enabled: false,
            mic_device_id: None,
            output_resolution: otomachi_common::OutputResolution::Native,
            allow_software_encoder: false,
            encoder: "auto".to_string(),
            quality_preset: "equilibrado".to_string(),
            codec: otomachi_common::Codec::H264,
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
                    | PipelineEvent::Thumbnail(_)
                    | PipelineEvent::Warning(_)
                    | PipelineEvent::Fatal(_) => {}
                }
                service.handle_pipeline_event(event);
            }
            Ok(None) | Err(_) => break,
        }
    }
    // Save while the pipeline is still running, as the hotkey does: the audio
    // path lags the video by its encoder latency at this instant.
    let saved = service.save_replay("av", save_secs).await.unwrap();
    assert_eq!(saved.path.extension().and_then(|e| e.to_str()), Some("mp4"));

    handle.stop();
    // Events queued (and the audio drained at shutdown) before the thread stopped.
    while let Ok((_, event)) = rx.try_recv() {
        match &event {
            PipelineEvent::Packet(_) => video_packets += 1,
            PipelineEvent::AudioStream(_) => audio_stream = true,
            PipelineEvent::Audio(_) => audio_packets += 1,
            PipelineEvent::Stream(_)
            | PipelineEvent::Thumbnail(_)
            | PipelineEvent::Warning(_)
            | PipelineEvent::Fatal(_) => {}
        }
        service.handle_pipeline_event(event);
    }
    eprintln!(
        "events: video packets {video_packets}, audio packets {audio_packets}, audio stream {audio_stream}"
    );
    if video_packets == 0 && std::env::var_os("CI").is_some() {
        // No way to tell "no display frames" from a bug on a headless runner.
        eprintln!("SKIP: no frames captured on CI (headless session)");
        return;
    }
    assert!(video_packets > 0, "no video packets");
    if !audio_stream {
        eprintln!("SKIP: no audio stream (no loopback device or AAC MFT)");
        return;
    }
    assert!(
        audio_packets > 0,
        "audio stream started but no AAC frames arrived"
    );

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

    let (sv, dv) = stream_times(&saved.path, "v:0");
    let (sa, da) = stream_times(&saved.path, "a:0");
    // Audio runs from its start offset to start + duration; compare end points.
    let end_gap_ms = ((sv + dv) - (sa + da)).abs() * 1000.0;
    let start_gap_ms = (sv - sa).abs() * 1000.0;
    eprintln!(
        "A/V: video {dv:.3} s (start {sv:.3}), audio {da:.3} s (start {sa:.3}),          duration gap {:.1} ms, end gap {end_gap_ms:.1} ms, start gap {start_gap_ms:.1} ms",
        (dv - da).abs() * 1000.0
    );
    assert!(
        end_gap_ms <= 20.0,
        "A/V end out of sync by {end_gap_ms:.1} ms"
    );
    assert!(
        start_gap_ms <= 25.0,
        "A/V start offset {start_gap_ms:.1} ms"
    );

    // Exact length (edit list hides the lead-in GOP): only when the buffer held
    // more than the request, otherwise the clip is legitimately shorter.
    if secs >= u64::from(save_secs) + 2 {
        let want = f64::from(save_secs);
        let frame = 1.0 / f64::from(fps);
        let format = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration",
                "-of",
                "csv=p=0",
            ])
            .arg(&saved.path)
            .output()
            .unwrap();
        let total: f64 = String::from_utf8_lossy(&format.stdout)
            .trim()
            .parse()
            .unwrap();
        let counted = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-count_frames",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=nb_read_frames",
                "-of",
                "csv=p=0",
            ])
            .arg(&saved.path)
            .output()
            .unwrap();
        let frames: f64 = String::from_utf8_lossy(&counted.stdout)
            .trim()
            .parse()
            .unwrap();
        eprintln!(
            "length: format {total:.3} s (want {want}), video frames {frames} (capture rate {:.1}/s), saved {:.3} s",
            video_packets as f64 / secs as f64,
            saved.duration_seconds
        );
        // The tail may be trimmed to the audio end (<= ~2 AAC frames) on top of 1 frame.
        assert!(
            (total - want).abs() <= frame + 0.05,
            "clip is {total:.3} s, not {want} s"
        );
        // Never more frames than the target rate allows; fewer only when the display
        // (e.g. 60 Hz at 120 fps) delivers less.
        assert!(
            frames <= want * f64::from(fps) + 1.0,
            "{frames} frames in {want} s"
        );
        assert!(
            frames >= want * f64::from(fps) * 0.5,
            "{frames} frames in {want} s"
        );
        assert!((dv - want).abs() <= frame + 0.05 && (da - want).abs() <= 0.05 + frame);
    }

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
