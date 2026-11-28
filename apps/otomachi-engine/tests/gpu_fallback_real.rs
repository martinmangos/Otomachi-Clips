//! GPU frame path fallback (ADR-026 step 5): force each way the GPU path can
//! fail and check the engine keeps capturing on the CPU path without cutting
//! the replay. Real WGC + hardware MFT; skips cleanly when there is no display,
//! no hardware encoder or no GPU path (e.g. a headless CI runner).

#![cfg(windows)]

#[path = "support/ffmpeg.rs"]
mod ffmpeg;
#[path = "support/recording.rs"]
mod recording;

use std::io::Write;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use otomachi_common::EngineConfig;
use otomachi_encoder_win::fault::{self, Fault};
use recording::Recording;

const CPU_FALLBACK: &str = "GPU frame path unavailable; using the CPU path";
const ENCODE_FALLBACK: &str = "GPU encode failed; switching to the CPU path";

/// Faults are process-global: one case at a time.
static SERIAL: Mutex<()> = Mutex::new(());
static LOG: Mutex<Vec<u8>> = Mutex::new(Vec::new());

struct LogWriter;

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        LOG.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn lock_and_capture_logs() -> MutexGuard<'static, ()> {
    static INIT: OnceLock<()> = OnceLock::new();
    let guard = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    INIT.get_or_init(|| {
        let _ = tracing::subscriber::set_global_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(|| LogWriter)
                .finish(),
        );
    });
    LOG.lock().unwrap().clear();
    guard
}

fn log_count(needle: &str) -> usize {
    String::from_utf8_lossy(&LOG.lock().unwrap())
        .matches(needle)
        .count()
}

/// Packets the timeline checks need (the first 10 are the encoder warm-up).
const MIN_PACKETS: usize = 30;

/// Runs the real pipeline with `fault` armed and returns once the clip saved
/// across the switch has been checked. `expect_log` is the single
/// fallback line the fault must produce; `streams` the Stream events expected.
fn run_case(fault: Fault, expect_log: &str, streams: usize, max_gap_frames: i64) {
    let _guard = lock_and_capture_logs();
    fault::inject(fault);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(case(expect_log, streams, max_gap_frames));
    fault::clear();
}

async fn case(expect_log: &str, streams: usize, max_gap_frames: i64) {
    let mut config = EngineConfig::default();
    // Longer than the longest run, so nothing is evicted before the clip is checked.
    config.replay_duration_seconds = 60;
    let fps = config.target_fps;
    let Some(mut recording) = Recording::start(config, |_| {}) else {
        return;
    };
    // Runs until there is enough to check, not for a fixed time: a debug build
    // converts on the CPU at a few frames per second on large screens.
    let enough = |c: &recording::Counts| {
        c.video >= MIN_PACKETS && c.streams >= streams && log_count(expect_log) > 0
    };
    if !recording.record(Duration::from_secs(40), enough).await {
        return;
    }
    recording.stop();
    if recording.counts.video == 0 || log_count(expect_log) == 0 {
        // Headless session, no hardware MFT or no GPU path: nothing to test.
        assert!(
            std::env::var_os("CI").is_some() || recording.counts.video == 0,
            "fault did not trigger the expected fallback ({expect_log:?}); log:
{}",
            String::from_utf8_lossy(&LOG.lock().unwrap())
        );
        eprintln!("SKIP: GPU path not exercised on this machine");
        return;
    }
    assert_eq!(log_count(expect_log), 1, "fallback must be logged once");
    assert_eq!(recording.counts.streams, streams, "Stream events");
    check_timeline(&recording.counts.pts, fps, max_gap_frames);
    let pts = recording.counts.pts.clone();
    let saved = recording.service.save_replay("fallback", 60).await.unwrap();
    check_clip(&saved.path, &pts, fps);
}

/// Replay not reset: timestamps are strictly increasing across the switch and
/// the largest hole is a couple of frames (an encoder re-creation).
fn check_timeline(pts: &[i64], fps: u32, max_gap_frames: i64) {
    assert!(pts.windows(2).all(|w| w[0] < w[1]), "pts not monotonic");
    let frame_ns = 1_000_000_000 / i64::from(fps);
    // The first packets include the encoder warm-up (same without any fault).
    let gap = pts[10..].windows(2).map(|w| w[1] - w[0]).max().unwrap_or(0);
    eprintln!(
        "packets={} max_gap={:.1} frames",
        pts.len(),
        gap as f64 / frame_ns as f64
    );
    // Debug builds convert on the CPU too slowly for any timing bound.
    assert!(
        cfg!(debug_assertions) || gap <= max_gap_frames * frame_ns,
        "gap of {gap} ns across the switch"
    );
}

/// The clip from across the switch decodes and holds every packet, and spans
/// exactly their timeline: no time lost or added by the switch.
fn check_clip(path: &std::path::Path, pts: &[i64], fps: u32) {
    let entries = [
        "-count_frames",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=nb_read_frames:format=duration",
        "-of",
        "csv=p=0",
    ];
    let Some(text) = ffmpeg::probe(path, &entries) else {
        return;
    };
    let mut lines = text.lines();
    let frames: usize = lines.next().unwrap().trim().parse().unwrap();
    let duration: f64 = lines.next().unwrap().trim().parse().unwrap();
    assert_eq!(frames, pts.len(), "decoded frames vs packets");
    let span = (pts[pts.len() - 1] - pts[0]) as f64 / 1e9 + 1.0 / f64::from(fps);
    assert!(
        (duration - span).abs() < 0.05,
        "clip {duration:.3}s vs packets {span:.3}s"
    );
    ffmpeg::assert_decodes_cleanly(path);
}

#[test]
fn d3d_manager_rejected_falls_back_to_cpu() {
    run_case(Fault::D3dManager, CPU_FALLBACK, 1, 2);
}

#[test]
fn video_processor_failure_falls_back_to_cpu() {
    run_case(Fault::VideoProcessor, CPU_FALLBACK, 1, 2);
}

#[test]
fn encode_gpu_failure_midstream_falls_back_to_cpu() {
    // A second encoder (CPU path) replaces the first: a new Stream, same size.
    // Re-creating the MFT leaves a hole of ~8 frames at 60 fps (~130 ms).
    run_case(Fault::EncodeGpuAfter(60), ENCODE_FALLBACK, 2, 12);
}
