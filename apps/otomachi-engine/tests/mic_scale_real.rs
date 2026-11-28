//! Real tests for ADR-023: microphone mix and output scaling.
//!
//! Each test skips (with a reason on stderr) when the hardware or tool it needs
//! is missing: no capture device, no WGC/encoder, no ffprobe/ffmpeg.
#![cfg(windows)]

#[path = "support/ffmpeg.rs"]
mod ffmpeg;
#[path = "support/recording.rs"]
mod recording;

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use otomachi_audio::{DeviceKind, list_devices, qpc_now_ns};
use otomachi_common::{EngineConfig, OutputResolution};
use otomachi_engine::audio::{AudioOptions, spawn_worker};
use otomachi_engine::pipeline::{PipelineEvent, fit_size, real_sources};
use recording::Recording;

#[derive(Default)]
struct Seen {
    stream: AtomicBool,
    frames: AtomicU64,
    warnings: Mutex<Vec<String>>,
}

/// Runs the audio worker for `secs` seconds and returns what it sent.
fn run_audio(options: AudioOptions, secs: u64) -> Arc<Seen> {
    let seen = Arc::new(Seen::default());
    let sink = Arc::clone(&seen);
    let send: Box<dyn FnMut(PipelineEvent) -> bool + Send> = Box::new(move |event| {
        match event {
            PipelineEvent::AudioStream(info) => {
                assert_eq!((info.sample_rate, info.channels), (48_000, 2));
                sink.stream.store(true, Ordering::SeqCst);
            }
            PipelineEvent::Audio(_) => {
                sink.frames.fetch_add(1, Ordering::SeqCst);
            }
            PipelineEvent::Warning(m) => sink.warnings.lock().unwrap().push(m),
            _ => {}
        }
        true
    });
    let origin = Arc::new(AtomicI64::new(qpc_now_ns()));
    let stop = Arc::new(AtomicBool::new(false));
    let paused = Arc::new(AtomicBool::new(false));
    let handle = spawn_worker(origin, Arc::clone(&stop), paused, options, send).unwrap();
    std::thread::sleep(Duration::from_secs(secs));
    stop.store(true, Ordering::SeqCst);
    handle.join().unwrap();
    seen
}

#[test]
fn microphone_alone_and_mixed_with_system_produce_aac() {
    let mics = match list_devices(DeviceKind::Capture) {
        Ok(m) if !m.is_empty() => m,
        other => {
            eprintln!("SKIP: no capture device ({other:?})");
            return;
        }
    };
    eprintln!("capture devices: {mics:?}");
    for (label, system) in [("mic only", false), ("mic + system", true)] {
        let seen = run_audio(
            AudioOptions {
                system,
                mic: true,
                mic_device_id: None,
            },
            2,
        );
        let frames = seen.frames.load(Ordering::SeqCst);
        let warnings = seen.warnings.lock().unwrap().clone();
        eprintln!(
            "{label}: stream={} aac_frames={frames} warnings={warnings:?}",
            seen.stream.load(Ordering::SeqCst)
        );
        if !warnings.is_empty() && !seen.stream.load(Ordering::SeqCst) {
            eprintln!("SKIP {label}: microphone could not be opened: {warnings:?}");
            continue;
        }
        assert!(
            seen.stream.load(Ordering::SeqCst),
            "{label}: no AudioStream"
        );
        // 2 s of 48 kHz is ~94 AAC frames of 1024; allow for startup and drain.
        assert!(frames >= 60, "{label}: only {frames} AAC frames");
    }
}

#[test]
fn unknown_microphone_warns_and_does_not_start_audio() {
    let seen = run_audio(
        AudioOptions {
            system: false,
            mic: true,
            mic_device_id: Some("{0.0.1.00000000}.{00000000-0000-0000-0000-000000000000}".into()),
        },
        1,
    );
    let warnings = seen.warnings.lock().unwrap().clone();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("micrófono"), "{warnings:?}");
    assert!(!seen.stream.load(Ordering::SeqCst));
}

#[tokio::test]
async fn pipeline_scales_to_720p_and_the_mp4_decodes() {
    if !ffmpeg::tool_available("ffprobe") || !ffmpeg::tool_available("ffmpeg") {
        eprintln!("SKIP: ffprobe/ffmpeg not found in PATH");
        return;
    }
    let Some(native) = real_sources().ok().and_then(|s| {
        s.into_iter()
            .find(|i| i.id == "monitor:0")
            .and_then(|i| i.resolution)
    }) else {
        eprintln!("SKIP: monitor:0 not available");
        return;
    };
    let expected = fit_size(native.0 & !1, native.1 & !1, OutputResolution::P720);

    let mut config = EngineConfig::default();
    config.replay_duration_seconds = 10;
    let Some(mut recording) =
        Recording::start(config, |p| p.output_resolution = OutputResolution::P720)
    else {
        return;
    };
    if !recording.record(Duration::from_secs(3), |_| false).await {
        return;
    }
    recording.stop();
    if recording.headless() {
        return;
    }
    assert_eq!(
        recording.counts.resolution,
        Some(expected),
        "stream size (source {native:?})"
    );

    let saved = recording.service.save_replay("scaled", 10).await.unwrap();
    let entries = [
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=width,height",
        "-of",
        "csv=p=0:s=x",
    ];
    let size = ffmpeg::probe(&saved.path, &entries).expect("ffprobe");
    eprintln!("source {native:?} -> ffprobe {size}");
    assert_eq!(size, format!("{}x{}", expected.0, expected.1));
    ffmpeg::assert_decodes_cleanly(&saved.path);
}
