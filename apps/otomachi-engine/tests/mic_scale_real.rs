//! Real tests for ADR-023: microphone mix and output scaling.
//!
//! Each test skips (with a reason on stderr) when the hardware or tool it needs
//! is missing: no capture device, no WGC/encoder, no ffprobe/ffmpeg.
#![cfg(windows)]

use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use otomachi_audio::{DeviceKind, list_devices, qpc_now_ns};
use otomachi_common::{EngineConfig, OutputResolution};
use otomachi_engine::audio::{AudioOptions, spawn_worker};
use otomachi_engine::pipeline::{
    PipelineConfig, PipelineEvent, fit_size, parse_source, real_sources, resolve_source,
    spawn_pipeline,
};
use otomachi_engine::service::EngineService;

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

fn tool_available(name: &str) -> bool {
    Command::new(name)
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[tokio::test]
async fn pipeline_scales_to_720p_and_the_mp4_decodes() {
    if !tool_available("ffprobe") || !tool_available("ffmpeg") {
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

    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = 10;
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
            output_resolution: OutputResolution::P720,
            allow_software_encoder: false,
            encoder: "auto".to_string(),
            quality_preset: "equilibrado".to_string(),
            codec: otomachi_common::Codec::H264,
        },
        tx,
        1,
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    let (mut packets, mut stream) = (0u64, None);
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let next = async { rx.recv().await.map(|(_, event)| event) };
        match tokio::time::timeout(remaining, next).await {
            Ok(Some(PipelineEvent::Fatal(message))) => {
                handle.stop();
                if packets == 0 {
                    eprintln!("SKIP: real pipeline unavailable: {message}");
                    return;
                }
                panic!("pipeline failed: {message}");
            }
            Ok(Some(event)) => {
                match &event {
                    PipelineEvent::Packet(_) => packets += 1,
                    PipelineEvent::Stream(info) => stream = Some((info.width, info.height)),
                    _ => {}
                }
                service.handle_pipeline_event(event);
            }
            Ok(None) | Err(_) => break,
        }
    }
    handle.stop();
    while let Ok((_, event)) = rx.try_recv() {
        service.handle_pipeline_event(event);
    }
    if packets == 0 && std::env::var_os("CI").is_some() {
        // No way to tell "no display frames" from a bug on a headless runner.
        eprintln!("SKIP: no frames captured on CI (headless session)");
        return;
    }
    assert!(packets > 0, "no packets");
    assert_eq!(stream, Some(expected), "stream size (source {native:?})");

    let saved = service.save_replay("scaled", 10).await.unwrap();
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=p=0:s=x",
        ])
        .arg(&saved.path)
        .output()
        .unwrap();
    let size = String::from_utf8_lossy(&probe.stdout).trim().to_string();
    eprintln!("source {native:?} -> ffprobe {size}");
    assert_eq!(size, format!("{}x{}", expected.0, expected.1));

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
