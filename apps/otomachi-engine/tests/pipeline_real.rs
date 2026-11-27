//! Real pipeline test: WGC (monitor 0) → Media Foundation H.264 → engine
//! service → saved `.clip` + `.mp4`. Skips when WGC or an H.264 MFT is missing.
//!
//! `OTOMACHI_IT_SECS` overrides the capture duration (default 2 s).

#![cfg(windows)]

use std::time::{Duration, Instant};

use otomachi_common::EngineConfig;
use otomachi_engine::pipeline::{
    PipelineConfig, PipelineEvent, parse_source, resolve_source, spawn_pipeline,
};
use otomachi_engine::service::EngineService;

fn has_bytes(data: &[u8], needle: &[u8]) -> bool {
    data.windows(needle.len()).any(|w| w == needle)
}

#[tokio::test]
async fn real_pipeline_saves_playable_mp4() {
    let secs: u64 = std::env::var("OTOMACHI_IT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);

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
            // This test checks the video path only; see `av_real.rs` for audio.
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
    let stats = handle.stats();

    let started = Instant::now();
    let deadline = started + Duration::from_secs(secs);
    let mut packets = 0u64;
    let mut resolution = None;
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
                match &event {
                    PipelineEvent::Packet(_) => packets += 1,
                    PipelineEvent::Stream(info) => resolution = Some((info.width, info.height)),
                    PipelineEvent::Fatal(_)
                    | PipelineEvent::Thumbnail(_)
                    | PipelineEvent::Warning(_)
                    | PipelineEvent::AudioStream(_)
                    | PipelineEvent::Audio(_) => {}
                }
                service.handle_pipeline_event(event);
            }
            Ok(None) | Err(_) => break,
        }
    }
    handle.stop();
    // Events queued before the thread stopped.
    while let Ok((_, event)) = rx.try_recv() {
        if matches!(event, PipelineEvent::Packet(_)) {
            packets += 1;
        }
        service.handle_pipeline_event(event);
    }
    let elapsed = started.elapsed().as_secs_f64();

    let snap = stats.snapshot();
    eprintln!(
        "RESULT resolution={:?} secs={elapsed:.2} captured={} dropped={} encoded={} repeated={} \
         slow={} packets={} ({:.1}/s) encode_fps={:.1} kbps={:.0}",
        resolution,
        snap.frames_captured,
        snap.frames_dropped,
        snap.frames_encoded,
        snap.frames_repeated,
        snap.slow_encodes,
        snap.packets,
        snap.packets as f64 / elapsed,
        snap.frames_encoded as f64 / elapsed,
        snap.bytes as f64 * 8.0 / 1000.0 / elapsed,
    );

    if packets == 0 && std::env::var_os("CI").is_some() {
        // No way to tell "no display frames" from a bug on a headless runner.
        eprintln!("SKIP: no frames captured on CI (headless session)");
        return;
    }
    assert!(packets > 0, "no packets produced");
    let saved = service.save_replay("integration", 10).await.unwrap();
    assert!(saved.path.exists());

    // The returned path is the MP4 export; the `.clip` sits next to it.
    assert_eq!(saved.path.extension().and_then(|e| e.to_str()), Some("mp4"));
    assert!(saved.path.with_extension("clip").exists());
    // The pipeline sent a frame copy, so the clip has a thumbnail.
    assert!(saved.path.with_extension("jpg").exists());
    let mp4 = std::fs::read(&saved.path).unwrap();
    assert_eq!(&mp4[4..8], b"ftyp", "MP4 must start with an ftyp box");
    assert!(has_bytes(&mp4, b"avcC"), "avcC (SPS/PPS) box not found");
    assert!(has_bytes(&mp4, b"moov"), "moov box not found");
    eprintln!("saved {} ({} bytes mp4)", saved.path.display(), mp4.len());

    // Timestamps must be CFR/monotonic: ffmpeg (when installed) decodes the
    // clip to a null muxer without a single error/warning (e.g. the
    // "non monotonically increasing dts" ones).
    match std::process::Command::new("ffmpeg")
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
