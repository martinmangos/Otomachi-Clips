//! Real pipeline test: WGC (monitor 0) → Media Foundation H.264 → engine
//! service → saved `.clip` + `.mp4`. Skips when WGC or an H.264 MFT is missing.
//!
//! `OTOMACHI_IT_SECS` overrides the capture duration (default 2 s).

#![cfg(windows)]

#[path = "support/ffmpeg.rs"]
mod ffmpeg;
#[path = "support/recording.rs"]
mod recording;

use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use otomachi_common::EngineConfig;
use otomachi_engine::pipeline::PipelineStats;
use recording::Recording;

fn has_bytes(data: &[u8], needle: &[u8]) -> bool {
    data.windows(needle.len()).any(|w| w == needle)
}

fn print_rates(stats: &PipelineStats, resolution: Option<(u32, u32)>, elapsed: f64) {
    let snap = stats.snapshot();
    eprintln!(
        "RESULT resolution={resolution:?} secs={elapsed:.2} captured={} dropped={} encoded={} \
         repeated={} slow={} packets={} ({:.1}/s) encode_fps={:.1} kbps={:.0}",
        snap.frames_captured,
        snap.frames_dropped,
        snap.frames_encoded,
        snap.frames_repeated,
        snap.slow_encodes,
        stats.packets.load(Ordering::Relaxed),
        snap.packets as f64 / elapsed,
        snap.frames_encoded as f64 / elapsed,
        snap.bytes as f64 * 8.0 / 1000.0 / elapsed,
    );
}

/// The MP4 export, its `.clip` and thumbnail, and its boxes.
fn check_saved_files(mp4_path: &Path) {
    assert_eq!(mp4_path.extension().and_then(|e| e.to_str()), Some("mp4"));
    assert!(mp4_path.with_extension("clip").exists());
    // The pipeline sent a frame copy, so the clip has a thumbnail.
    assert!(mp4_path.with_extension("jpg").exists());
    let mp4 = std::fs::read(mp4_path).unwrap();
    assert_eq!(&mp4[4..8], b"ftyp", "MP4 must start with an ftyp box");
    assert!(has_bytes(&mp4, b"avcC"), "avcC (SPS/PPS) box not found");
    assert!(has_bytes(&mp4, b"moov"), "moov box not found");
    eprintln!("saved {} ({} bytes mp4)", mp4_path.display(), mp4.len());
}

#[tokio::test]
async fn real_pipeline_saves_playable_mp4() {
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = 10;
    // Video only; see `av_real.rs` for audio.
    let Some(mut recording) = Recording::start(config, |_| {}) else {
        return;
    };
    let stats = recording.stats();
    let started = Instant::now();
    let limit = Duration::from_secs(recording::capture_seconds(2));
    if !recording.record(limit, |_| false).await {
        return;
    }
    recording.stop();
    let elapsed = started.elapsed().as_secs_f64();
    print_rates(&stats, recording.counts.resolution, elapsed);
    if recording.headless() {
        return;
    }
    let saved = recording
        .service
        .save_replay("integration", 10)
        .await
        .unwrap();
    check_saved_files(&saved.path);
    // Timestamps must be constant-frame-rate and monotonic.
    ffmpeg::assert_decodes_cleanly(&saved.path);
}
