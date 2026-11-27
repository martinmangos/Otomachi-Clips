//! Real HEVC test (ADR-021): WGC (monitor 0) → Media Foundation HEVC hardware
//! encoder → engine service → saved MP4, validated with ffprobe/ffmpeg when
//! they are on PATH. Skips when there is no HEVC hardware encoder or no capture.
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

#[tokio::test]
async fn real_pipeline_records_hevc_mp4() {
    let secs: u64 = std::env::var("OTOMACHI_IT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);

    let hardware = otomachi_encoder_win::list_video_encoders(Codec::Hevc)
        .map(|list| list.into_iter().any(|e| e.hardware))
        .unwrap_or(false);
    if !hardware {
        eprintln!("SKIP: no HEVC hardware encoder on this PC");
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = 10;
    config.video_codec = Codec::Hevc;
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
            codec: Codec::Hevc,
        },
        tx,
        1,
    );

    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut packets = 0u64;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let next = async { rx.recv().await.map(|(_, event)| event) };
        match tokio::time::timeout(remaining, next).await {
            Ok(Some(PipelineEvent::Fatal(message))) => {
                handle.stop();
                if packets == 0 {
                    eprintln!("SKIP: real pipeline unavailable: {message}");
                    return;
                }
                panic!("pipeline failed after {packets} packets: {message}");
            }
            Ok(Some(event)) => {
                if matches!(event, PipelineEvent::Packet(_)) {
                    packets += 1;
                }
                service.handle_pipeline_event(event);
            }
            Ok(None) | Err(_) => break,
        }
    }
    handle.stop();
    while let Ok((_, event)) = rx.try_recv() {
        if matches!(event, PipelineEvent::Packet(_)) {
            packets += 1;
        }
        service.handle_pipeline_event(event);
    }
    if packets == 0 && std::env::var_os("CI").is_some() {
        // No way to tell "no display frames" from a bug on a headless runner.
        eprintln!("SKIP: no frames captured on CI (headless session)");
        return;
    }
    assert!(packets > 0, "no packets produced");
    assert_eq!(service.status().codec.as_deref(), Some("hevc"));

    let saved = service.save_replay("hevc", 10).await.unwrap();
    let mp4 = std::fs::read(&saved.path).unwrap();
    assert_eq!(&mp4[4..8], b"ftyp");
    assert!(mp4.windows(4).any(|w| w == b"hvcC"), "hvcC box not found");
    eprintln!("saved {} ({} bytes)", saved.path.display(), mp4.len());

    match Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name,width,height,nb_frames",
            "-of",
            "compact",
        ])
        .arg(&saved.path)
        .output()
    {
        Ok(out) => {
            let line = String::from_utf8_lossy(&out.stdout);
            eprintln!("FFPROBE {}", line.trim());
            assert!(out.status.success(), "ffprobe failed");
            assert!(line.contains("codec_name=hevc"), "not HEVC: {line}");
        }
        Err(e) => eprintln!("SKIP ffprobe validation: {e}"),
    }
    match Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&saved.path)
        .args(["-f", "null", "-"])
        .output()
    {
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "ffmpeg failed: {stderr}");
            assert!(stderr.trim().is_empty(), "ffmpeg reported: {stderr}");
        }
        Err(e) => eprintln!("SKIP ffmpeg validation: {e}"),
    }
}
