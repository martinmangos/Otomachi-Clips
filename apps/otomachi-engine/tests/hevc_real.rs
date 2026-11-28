//! Real HEVC test (ADR-021): WGC (monitor 0) → Media Foundation HEVC hardware
//! encoder → engine service → saved MP4, validated with ffprobe/ffmpeg when
//! they are on PATH. Skips when there is no HEVC hardware encoder or no capture.
//!
//! `OTOMACHI_IT_SECS` overrides the capture duration (default 3 s).

#![cfg(windows)]

#[path = "support/ffmpeg.rs"]
mod ffmpeg;
#[path = "support/recording.rs"]
mod recording;

use std::time::Duration;

use otomachi_common::{Codec, EngineConfig};
use recording::Recording;

#[tokio::test]
async fn real_pipeline_records_hevc_mp4() {
    let hardware = otomachi_encoder_win::list_video_encoders(Codec::Hevc)
        .map(|list| list.into_iter().any(|e| e.hardware))
        .unwrap_or(false);
    if !hardware {
        eprintln!("SKIP: no HEVC hardware encoder on this PC");
        return;
    }
    let mut config = EngineConfig::default();
    config.replay_duration_seconds = 10;
    config.video_codec = Codec::Hevc;
    let Some(mut recording) = Recording::start(config, |_| {}) else {
        return;
    };
    let limit = Duration::from_secs(recording::capture_seconds(3));
    if !recording.record(limit, |_| false).await {
        return;
    }
    recording.stop();
    if recording.headless() {
        return;
    }
    assert_eq!(recording.service.status().codec.as_deref(), Some("hevc"));

    let saved = recording.service.save_replay("hevc", 10).await.unwrap();
    let mp4 = std::fs::read(&saved.path).unwrap();
    assert_eq!(&mp4[4..8], b"ftyp");
    assert!(mp4.windows(4).any(|w| w == b"hvcC"), "hvcC box not found");
    eprintln!("saved {} ({} bytes)", saved.path.display(), mp4.len());

    let entries = [
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=codec_name,width,height,nb_frames",
        "-of",
        "compact",
    ];
    if let Some(line) = ffmpeg::probe(&saved.path, &entries) {
        eprintln!("FFPROBE {line}");
        assert!(line.contains("codec_name=hevc"), "not HEVC: {line}");
    }
    ffmpeg::assert_decodes_cleanly(&saved.path);
}
