//! GPU frame path fallback (ADR-026 step 5): force each way the GPU path can
//! fail and check the engine keeps capturing on the CPU path without cutting
//! the replay. Real WGC + hardware MFT; skips cleanly when there is no display,
//! no hardware encoder or no GPU path (e.g. a headless CI runner).

#![cfg(windows)]

use std::io::Write;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use otomachi_common::EngineConfig;
use otomachi_encoder_win::fault::{self, Fault};
use otomachi_engine::pipeline::{
    PipelineConfig, PipelineEvent, parse_source, resolve_source, spawn_pipeline,
};
use otomachi_engine::service::EngineService;

const CPU_FALLBACK: &str = "GPU frame path unavailable; using the CPU path";
const ENCODE_FALLBACK: &str = "GPU encode failed; switching to the CPU path";
const GPU_RETRY: &str = "GPU frame path restored; recreating the encoder";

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

fn tool(name: &str, args: &[&str], path: &std::path::Path) -> Option<std::process::Output> {
    std::process::Command::new(name)
        .args(args)
        .arg(path)
        .output()
        .ok()
}

/// Runs the real pipeline for `secs` with `fault` armed and returns once the
/// clip saved across the switch has been checked. `expect_log` is the single
/// fallback line the fault must produce; `streams` the Stream events expected.
fn run_case(
    fault: Fault,
    expect_log: &str,
    streams: usize,
    max_gap_frames: i64,
    secs: u64,
    replay_secs: u32,
) {
    let _guard = lock_and_capture_logs();
    // These cases exercise the MFT's GPU path and its CPU fallback; the NVENC SDK
    // would swap SPS/PPS mid-clip (the service then clears the buffer, see
    // `changed_codec_config_clears_the_replay_buffer`).
    // SAFETY: `_guard` serializes the tests of this binary.
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("OTOMACHI_NVENC_SDK", "0");
    }
    fault::inject(fault);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(case(expect_log, streams, max_gap_frames, secs, replay_secs));
    fault::clear();
}

async fn case(expect_log: &str, streams: usize, max_gap_frames: i64, secs: u64, replay_secs: u32) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = replay_secs;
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
            audio: false,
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
    let (mut pts, mut stream_events) = (Vec::new(), 0usize);
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let next = async { rx.recv().await.map(|(_, event)| event) };
        match tokio::time::timeout(remaining, next).await {
            Ok(Some(PipelineEvent::Fatal(message))) => {
                handle.stop();
                if pts.is_empty() {
                    eprintln!("SKIP: real pipeline unavailable: {message}");
                    return;
                }
                panic!("pipeline died after {} packets: {message}", pts.len());
            }
            Ok(Some(event)) => {
                match &event {
                    PipelineEvent::Packet(p) => pts.push(p.pts_ns),
                    PipelineEvent::Stream(_) => stream_events += 1,
                    _ => {}
                }
                service.handle_pipeline_event(event);
            }
            Ok(None) | Err(_) => break,
        }
    }
    handle.stop();
    while let Ok((_, event)) = rx.try_recv() {
        if let PipelineEvent::Packet(p) = &event {
            pts.push(p.pts_ns);
        }
        service.handle_pipeline_event(event);
    }

    if pts.is_empty() || log_count(expect_log) == 0 {
        // Headless session, no hardware MFT or no GPU path: nothing to test.
        assert!(
            std::env::var_os("CI").is_some() || pts.is_empty(),
            "fault did not trigger the expected fallback ({expect_log:?}); log:\n{}",
            String::from_utf8_lossy(&LOG.lock().unwrap())
        );
        eprintln!("SKIP: GPU path not exercised on this machine");
        return;
    }
    assert_eq!(log_count(expect_log), 1, "fallback must be logged once");
    assert_eq!(stream_events, streams, "Stream events");

    // Replay not reset: timestamps are strictly increasing across the switch
    // and the largest hole is a couple of frames (an encoder re-creation).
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

    // The clip from across the switch decodes and holds every packet.
    let saved = service.save_replay("fallback", replay_secs).await.unwrap();
    let first = pts[0];
    let last = pts[pts.len() - 1];
    let Some(probe) = tool(
        "ffprobe",
        &[
            "-v",
            "error",
            "-count_frames",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=nb_read_frames:format=duration",
            "-of",
            "csv=p=0",
        ],
        &saved.path,
    ) else {
        eprintln!("SKIP ffprobe/ffmpeg validation: not installed");
        return;
    };
    let text = String::from_utf8_lossy(&probe.stdout).into_owned();
    let mut lines = text.lines();
    let frames: i64 = lines.next().unwrap().trim().parse().unwrap();
    let duration: f64 = lines.next().unwrap().trim().parse().unwrap();
    assert_eq!(
        frames,
        i64::try_from(pts.len()).unwrap(),
        "decoded frames vs packets"
    );
    // The MP4 spans exactly the packets' timeline: no time lost or added by the switch.
    let span = (last - first) as f64 / 1e9 + 1.0 / f64::from(fps);
    assert!(
        (duration - span).abs() < 0.05,
        "clip {duration:.3}s vs packets {span:.3}s"
    );
    let out = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&saved.path)
        .args(["-f", "null", "-"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stderr.trim().is_empty(),
        "ffmpeg: {stderr}"
    );
}

#[test]
fn d3d_manager_rejected_falls_back_to_cpu() {
    run_case(Fault::D3dManager, CPU_FALLBACK, 1, 2, 4, 10);
}

#[test]
fn video_processor_failure_falls_back_to_cpu() {
    run_case(Fault::VideoProcessor, CPU_FALLBACK, 1, 2, 4, 10);
}

#[test]
fn encode_gpu_failure_midstream_falls_back_to_cpu() {
    // A second encoder (CPU path) replaces the first: a new Stream, same size.
    // Re-creating the MFT leaves a hole of ~8 frames at 60 fps (~130 ms).
    run_case(Fault::EncodeGpuAfter(60), ENCODE_FALLBACK, 2, 12, 4, 10);
}

#[test]
fn encode_gpu_failure_restores_the_gpu_path_without_losing_frames() {
    // One transient failure: CPU fallback, then the first retry at 30 s. The
    // clip must span both switches with every packet present.
    run_case(Fault::EncodeGpuAfter(60), ENCODE_FALLBACK, 3, 12, 35, 40);
    assert_eq!(
        log_count(GPU_RETRY),
        1,
        "GPU retry not logged once:\n{}",
        String::from_utf8_lossy(&LOG.lock().unwrap())
    );
}
