//! Real A/V pipeline (ADR-012): WGC (monitor 0) + Media Foundation H.264 +
//! WASAPI loopback + AAC-LC -> engine service -> `.mp4` with two tracks.
//! Skips when WGC, an encoder MFT or the audio device is unavailable, or when
//! ffprobe/ffmpeg are not in PATH.
//!
//! `OTOMACHI_IT_SECS` overrides the capture duration (default 3 s) and
//! `OTOMACHI_IT_FPS` the target frame rate (default: config default).
#![cfg(windows)]

#[path = "support/ffmpeg.rs"]
mod ffmpeg;
#[path = "support/recording.rs"]
mod recording;

use std::path::Path;
use std::time::Duration;

use otomachi_common::EngineConfig;
use recording::Recording;

/// `(start_time, duration)` in seconds of the stream selected by `selector` ("v:0" / "a:0").
fn stream_times(path: &Path, selector: &str) -> (f64, f64) {
    let entries = [
        "-select_streams",
        selector,
        "-show_entries",
        "stream=start_time,duration",
        "-of",
        "csv=p=0",
    ];
    let text = ffmpeg::probe(path, &entries).expect("ffprobe");
    let mut it = text.split(',').map(|v| v.parse::<f64>());
    match (it.next(), it.next()) {
        (Some(Ok(start)), Some(Ok(duration))) => (start, duration),
        _ => panic!("no start/duration for {selector}: {text:?}"),
    }
}

fn check_two_tracks(path: &Path) {
    let entries = [
        "-show_entries",
        "stream=codec_type,codec_name,sample_rate,channels",
        "-of",
        "compact",
    ];
    let streams = ffmpeg::probe(path, &entries).expect("ffprobe");
    eprintln!("ffprobe streams: {streams}");
    assert!(streams.contains("codec_name=h264"), "no H.264 stream");
    assert!(streams.contains("codec_name=aac"), "no AAC stream");
    assert_eq!(streams.matches("codec_type=").count(), 2, "{streams}");
}

/// Audio runs from its start offset to start + duration; compare end points.
fn check_sync(path: &Path) {
    let (video_start, video) = stream_times(path, "v:0");
    let (audio_start, audio) = stream_times(path, "a:0");
    let end_gap_ms = ((video_start + video) - (audio_start + audio)).abs() * 1000.0;
    let start_gap_ms = (video_start - audio_start).abs() * 1000.0;
    eprintln!(
        "A/V: video {video:.3} s (start {video_start:.3}), audio {audio:.3} s \
         (start {audio_start:.3}), duration gap {:.1} ms, end gap {end_gap_ms:.1} ms, \
         start gap {start_gap_ms:.1} ms",
        (video - audio).abs() * 1000.0
    );
    assert!(
        end_gap_ms <= 20.0,
        "A/V end out of sync by {end_gap_ms:.1} ms"
    );
    assert!(
        start_gap_ms <= 25.0,
        "A/V start offset {start_gap_ms:.1} ms"
    );
}

#[tokio::test]
async fn real_pipeline_saves_h264_and_aac_in_sync() {
    if !ffmpeg::tool_available("ffprobe") || !ffmpeg::tool_available("ffmpeg") {
        eprintln!("SKIP: ffprobe/ffmpeg not found in PATH");
        return;
    }
    let secs = recording::capture_seconds(3);
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = (secs as u32).max(10);
    if let Some(fps) = std::env::var("OTOMACHI_IT_FPS")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        config.target_fps = fps;
    }
    let Some(mut recording) = Recording::start(config, |p| p.audio = true) else {
        return;
    };
    if !recording.record(Duration::from_secs(secs), |_| false).await {
        return;
    }
    // Save while the pipeline is still running, as the hotkey does: the audio
    // path lags the video by its encoder latency at this instant.
    let saved = recording.service.save_replay("av", secs as u32).await;
    recording.stop();
    let counts = &recording.counts;
    eprintln!(
        "events: video packets {}, audio packets {}, audio stream {}",
        counts.video, counts.audio, counts.audio_stream
    );
    if recording.headless() {
        return;
    }
    let saved = saved.unwrap();
    assert_eq!(saved.path.extension().and_then(|e| e.to_str()), Some("mp4"));
    if !recording.counts.audio_stream {
        eprintln!("SKIP: no audio stream (no loopback device or AAC MFT)");
        return;
    }
    assert!(
        recording.counts.audio > 0,
        "audio stream started but no AAC frames arrived"
    );
    check_two_tracks(&saved.path);
    check_sync(&saved.path);
    ffmpeg::assert_decodes_cleanly(&saved.path);
}
