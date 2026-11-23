//! Real pipeline test: WGC (monitor 0) → Media Foundation H.264 → engine
//! service → saved `.clip` / `.h264`. Skips when WGC or an H.264 MFT is missing.
//!
//! `CLIPCORE_IT_SECS` overrides the capture duration (default 2 s).

#![cfg(windows)]

use std::time::{Duration, Instant};

use clipcore_common::EngineConfig;
use clipcore_engine::pipeline::{
    PipelineConfig, PipelineEvent, parse_source, resolve_source, spawn_pipeline,
};
use clipcore_engine::service::EngineService;

fn has_nal(data: &[u8], nal_type: u8) -> bool {
    data.windows(4)
        .any(|w| w[0] == 0 && w[1] == 0 && w[2] == 1 && w[3] & 0x1f == nal_type)
}

#[tokio::test]
async fn real_pipeline_saves_playable_h264() {
    let secs: u64 = std::env::var("CLIPCORE_IT_SECS")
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

    let source = resolve_source(parse_source("monitor:0").unwrap()).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(512);
    let mut handle = spawn_pipeline(
        PipelineConfig {
            source,
            fps,
            bitrate_kbps,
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
                    PipelineEvent::Fatal(_) => {}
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

    assert!(packets > 0, "no packets produced");
    let saved = service.save_replay("integration", 10).await.unwrap();
    assert!(saved.path.exists());

    let h264 = std::fs::read(saved.path.with_extension("h264")).unwrap();
    assert!(
        h264.starts_with(&[0, 0, 0, 1]) || h264.starts_with(&[0, 0, 1]),
        "stream must start with an Annex-B start code"
    );
    assert!(has_nal(&h264, 7), "SPS not found");
    assert!(has_nal(&h264, 5), "IDR slice not found");
    eprintln!("saved {} ({} bytes h264)", saved.path.display(), h264.len());
}
