//! Real encoder selection (ADR-026): auto, every H.264/HEVC encoder the PC lists
//! (hardware per adapter, software H.264) and a missing one. Each run captures
//! monitor:0 for a few seconds, saves a clip and checks its codec with ffprobe.
//! Skips without a display or without the encoder.
//!
//! `OTOMACHI_IT_SECS` overrides the capture duration (default 3 s).

#![cfg(windows)]

use std::process::Command;
use std::time::{Duration, Instant};

use otomachi_common::{Codec, EngineConfig};
use otomachi_engine::pipeline::{
    PipelineConfig, PipelineEvent, parse_source, resolve_source, spawn_pipeline,
};
use otomachi_engine::service::EngineService;

/// Runs one pipeline with `encoder`; returns (backend, hardware, warning, ffprobe codec).
async fn run(
    codec: Codec,
    encoder: &str,
    secs: u64,
) -> Option<(String, bool, Option<String>, String)> {
    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = 10;
    config.video_codec = codec;
    let (fps, bitrate_kbps) = (config.target_fps, config.target_bitrate_kbps);
    let mut service = EngineService::new(config, dir.path()).unwrap();
    service.set_real_pipeline("monitor:0");
    service.start_replay().unwrap();
    let source = resolve_source(parse_source("monitor:0").unwrap()).ok()?;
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
            encoder: encoder.to_string(),
            quality_preset: "equilibrado".to_string(),
            codec,
        },
        tx,
        1,
    );
    let deadline = Instant::now() + Duration::from_secs(secs);
    let (mut packets, mut backend, mut hardware, mut warning) = (0u64, String::new(), false, None);
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let next = async { rx.recv().await.map(|(_, event)| event) };
        match tokio::time::timeout(remaining, next).await {
            Ok(Some(PipelineEvent::Fatal(message))) => {
                handle.stop();
                panic!("{encoder}: pipeline failed: {message}");
            }
            Ok(Some(event)) => {
                match &event {
                    PipelineEvent::Packet(_) => packets += 1,
                    PipelineEvent::Stream(info) => {
                        backend = info.backend.clone();
                        hardware = info.hardware;
                    }
                    PipelineEvent::Warning(w) => warning = Some(w.clone()),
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
    if packets == 0 {
        return None;
    }
    let saved = service.save_replay("choice", 10).await.unwrap();
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name",
            "-of",
            "csv=p=0",
        ])
        .arg(&saved.path)
        .output()
        .expect("ffprobe on PATH");
    assert!(out.status.success(), "{encoder}: ffprobe failed");
    let probed = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Some((backend, hardware, warning, probed))
}

#[tokio::test]
async fn every_listed_encoder_produces_a_playable_clip() {
    let secs: u64 = std::env::var("OTOMACHI_IT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    let mut cases: Vec<(Codec, String)> = vec![(Codec::H264, "auto".into())];
    for codec in [Codec::H264, Codec::Hevc] {
        for e in otomachi_encoder_win::list_video_encoders(codec).unwrap_or_default() {
            if let Some(id) = e.id(codec) {
                cases.push((codec, id));
            }
        }
    }
    let sdk = otomachi_encoder_win::nvenc::Api::load().is_ok();
    let mut nvenc_ids = Vec::new();
    for (codec, id) in cases {
        let Some((backend, hardware, warning, probed)) = run(codec, &id, secs).await else {
            eprintln!("SKIP {id}: no frames captured");
            return;
        };
        eprintln!(
            "CHOICE {id} -> backend=\"{backend}\" hardware={hardware} codec_name={probed} warning={warning:?}"
        );
        let want = if codec == Codec::Hevc { "hevc" } else { "h264" };
        assert_eq!(probed, want, "{id}");
        assert!(warning.is_none(), "{id}: unexpected warning {warning:?}");
        if id.starts_with("nvenc:") {
            nvenc_ids.push((codec, id.clone()));
            // ADR-030: an NVIDIA adapter goes through the SDK when the driver has it.
            assert_eq!(backend.contains("SDK"), sdk, "{id}: backend {backend}");
        }
        if id.starts_with("software:") {
            assert!(!hardware, "{id} must be the CPU encoder");
        } else if id != "auto" {
            assert!(hardware, "{id} must be hardware");
        }
    }

    // OTOMACHI_NVENC_SDK=0 sends the same ids through the MFT.
    if let Some((codec, id)) = nvenc_ids.first() {
        // SAFETY: single test in this binary, no other thread reads the environment.
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("OTOMACHI_NVENC_SDK", "0")
        };
        let r = run(*codec, id, secs).await;
        #[allow(unsafe_code)]
        unsafe {
            std::env::remove_var("OTOMACHI_NVENC_SDK")
        };
        if let Some((backend, hardware, _, probed)) = r {
            assert!(!backend.contains("SDK") && hardware, "{id}: {backend}");
            assert_eq!(
                probed,
                if *codec == Codec::Hevc {
                    "hevc"
                } else {
                    "h264"
                }
            );
        }
    }

    // A missing encoder (no same-vendor GPU, so no LUID reassignment) falls back to auto and tells the UI.
    let missing = "amd:h264:00000000deadbeef";
    if let Some((_, hardware, warning, probed)) = run(Codec::H264, missing, secs).await {
        assert_eq!(probed, "h264");
        assert!(hardware, "auto fallback still picks hardware");
        assert!(warning.is_some_and(|w| w.contains("not available")));
    }
}
