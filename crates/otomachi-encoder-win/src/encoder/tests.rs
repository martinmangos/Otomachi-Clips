#![allow(
    clippy::await_holding_lock,
    reason = "each test has its own single-thread runtime; nothing else waits for the lock"
)]

use std::time::Instant;

use otomachi_common::Codec;
use otomachi_common::capture::FrameMeta;

use super::*;
use crate::bitstream::{annexb_nals, av1_obus, contains_nal, hevc_nal_type};
use crate::inventory::list_video_encoders;

fn settings(width: u32, height: u32) -> EncoderSettings {
    EncoderSettings {
        width,
        height,
        fps: 30,
        bitrate_kbps: 8000,
        gop_frames: 30,
        codec: Codec::H264,
    }
}

fn software_only(settings: EncoderSettings) -> Result<MfVideoEncoder, OtomachiError> {
    let options = EncoderOptions {
        hardware: false,
        ..EncoderOptions::default()
    };
    MfVideoEncoder::open(settings, options)
}

fn synthetic(w: usize, h: usize, i: usize) -> Vec<u8> {
    let mut d = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let o = (y * w + x) * 4;
            d[o] = ((x + i * 7) & 0xff) as u8;
            d[o + 1] = ((y * 2 + i * 3) & 0xff) as u8;
            d[o + 2] = ((x + y + i * 11) & 0xff) as u8;
            d[o + 3] = 255;
        }
    }
    d
}

fn frame(w: usize, h: usize, i: usize) -> CapturedFrame {
    CapturedFrame {
        meta: FrameMeta::new(
            std::time::Instant::now(),
            i as i64 * 33_333_333,
            Duration::from_nanos(33_333_333),
            false,
        ),
        data: synthetic(w, h, i),
    }
}

/// Checks the ADR-008 output contract of a complete encoded stream.
fn assert_valid_stream(packets: &[EncodedPacket], codec_config: Option<&[u8]>) {
    assert!(!packets.is_empty(), "no packets produced");
    assert!(packets[0].is_keyframe, "first packet must be a keyframe");
    for p in packets {
        assert!(
            p.data.starts_with(&[0, 0, 0, 1]) || p.data.starts_with(&[0, 0, 1]),
            "packet must start with an Annex-B start code"
        );
    }
    let has_sps = packets.iter().any(|p| contains_nal(&p.data, 7))
        || codec_config.is_some_and(|c| contains_nal(c, 7));
    assert!(has_sps, "SPS NAL not found");
    assert!(
        packets.windows(2).all(|w| w[0].pts_ns <= w[1].pts_ns),
        "PTS not monotonic"
    );
}

#[test]
fn rejects_odd_dimensions() {
    let _serial = crate::serial_media_test();
    let r = MfVideoEncoder::new(EncoderSettings {
        width: 641,
        height: 360,
        fps: 30,
        bitrate_kbps: 2000,
        gop_frames: 30,
        codec: Codec::H264,
    });
    assert!(matches!(r, Err(OtomachiError::Encoding(_))));
}

/// Encodes 60 frames of 720p with `codec` on hardware. Returns `None`
/// (after printing why) when this PC has no hardware encoder for it.
fn encode_hardware(codec: Codec) -> Option<(Vec<EncodedPacket>, MfVideoEncoder)> {
    let has_hw = list_video_encoders(codec)
        .map(|l| l.iter().any(|e| e.hardware))
        .unwrap_or(false);
    if !has_hw {
        eprintln!("SKIP: no hardware {codec:?} encoder on this PC");
        return None;
    }
    let mut enc = MfVideoEncoder::new(EncoderSettings {
        codec,
        ..settings(1280, 720)
    })
    .unwrap_or_else(|e| panic!("hardware {codec:?} listed but encoder failed: {e}"));
    assert!(enc.is_hardware());
    eprintln!("{codec:?} backend: {}", enc.backend_name());
    let mut packets = Vec::new();
    for i in 0..60 {
        packets.extend(enc.encode_sync(&frame(1280, 720, i)).unwrap());
    }
    packets.extend(enc.drain_sync().unwrap());
    Some((packets, enc))
}

#[test]
fn encodes_60_frames_720p_hevc_hardware() {
    let _serial = crate::serial_media_test();
    let Some((packets, enc)) = encode_hardware(Codec::Hevc) else {
        return;
    };
    assert!(!packets.is_empty(), "no packets produced");
    assert!(packets[0].is_keyframe, "first packet must be a keyframe");
    let cfg = enc.codec_config().expect("HEVC codec config");
    eprintln!(
        "HEVC packets={} keyframes={} codec_config={}B: {cfg:02x?}",
        packets.len(),
        packets.iter().filter(|p| p.is_keyframe).count(),
        cfg.len()
    );
    let types: Vec<u8> = annexb_nals(cfg).iter().map(|n| hevc_nal_type(n)).collect();
    for want in [32, 33, 34] {
        assert!(types.contains(&want), "NAL {want} missing in {types:?}");
    }
    assert!(
        packets.windows(2).all(|w| w[0].pts_ns <= w[1].pts_ns),
        "PTS not monotonic"
    );
    assert_eq!(packets.len(), 60, "every input frame must yield one packet");
}

#[test]
fn encodes_60_frames_720p_av1_hardware() {
    let _serial = crate::serial_media_test();
    let Some((packets, enc)) = encode_hardware(Codec::Av1) else {
        return;
    };
    assert!(packets[0].is_keyframe, "first packet must be a keyframe");
    let cfg = enc.codec_config().expect("AV1 sequence header");
    assert!(
        av1_obus(cfg).iter().any(|(kind, _)| *kind == 1),
        "no sequence header OBU in codec config"
    );
}

#[test]
fn hevc_av1_without_hardware_are_unsupported_not_software() {
    let _serial = crate::serial_media_test();
    // With a hardware MFT this builds; without one it must be Unsupported.
    for codec in [Codec::Hevc, Codec::Av1] {
        let has_hw = list_video_encoders(codec).is_ok_and(|l| l.iter().any(|e| e.hardware));
        let r = software_only(EncoderSettings {
            codec,
            ..settings(640, 360)
        });
        match (has_hw, r) {
            (false, Err(OtomachiError::Unsupported(m))) => assert!(m.contains("hardware")),
            (false, other) => panic!("expected Unsupported, got {:?}", other.map(|_| ())),
            (true, r) => assert!(r.is_ok_and(|e| e.is_hardware())),
        }
    }
}

#[tokio::test]
async fn encodes_real_h264_software() {
    let _serial = crate::serial_media_test();
    let mut enc = match software_only(settings(640, 360)) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("SKIP: no H.264 MFT available: {e}");
            return;
        }
    };
    assert!(
        !enc.is_hardware(),
        "software preference must not use hardware"
    );
    eprintln!("backend: {}", enc.backend_name());

    let mut packets = Vec::new();
    for i in 0..60 {
        packets.extend(enc.encode(frame(640, 360, i)).await.unwrap());
    }
    packets.extend(enc.drain().await.unwrap());
    assert_valid_stream(&packets, enc.codec_config());

    // A second drain must not fail.
    enc.drain().await.unwrap();
}

#[tokio::test]
async fn encodes_60_frames_720p_hardware_preferred() {
    let _serial = crate::serial_media_test();
    let listed_hw = list_video_encoders(Codec::H264)
        .map(|l| l.iter().any(|e| e.hardware))
        .unwrap_or(false);
    let mut enc = match MfVideoEncoder::new(settings(1280, 720)) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("SKIP: no H.264 MFT available: {e}");
            return;
        }
    };
    eprintln!(
        "backend: {} (hardware={}, hardware listed={listed_hw})",
        enc.backend_name(),
        enc.is_hardware()
    );
    if listed_hw {
        assert!(
            enc.is_hardware(),
            "a hardware MFT is listed but was not used"
        );
    }

    let mut packets = Vec::new();
    for i in 0..60 {
        packets.extend(enc.encode(frame(1280, 720, i)).await.unwrap());
    }
    packets.extend(enc.drain().await.unwrap());
    assert_valid_stream(&packets, enc.codec_config());
    eprintln!(
        "packets={} keyframes={} codec_config={:?}B",
        packets.len(),
        packets.iter().filter(|p| p.is_keyframe).count(),
        enc.codec_config().map(<[u8]>::len)
    );
    assert_eq!(packets.len(), 60, "every input frame must yield one packet");
}

#[tokio::test]
async fn rejects_mismatched_frame() {
    let _serial = crate::serial_media_test();
    let Ok(mut enc) = software_only(settings(640, 360)) else {
        eprintln!("SKIP: no H.264 MFT available");
        return;
    };
    let err = enc.encode(frame(320, 240, 0)).await.unwrap_err();
    assert!(matches!(err, OtomachiError::Encoding(m) if m.contains("mismatch")));
}

/// Benchmark: `cargo test --release -p otomachi-encoder-win -- --ignored bench --nocapture`.
#[tokio::test]
#[ignore = "benchmark; run with --release --ignored"]
async fn bench_software_vs_hardware_1080p_120_frames() {
    let _serial = crate::serial_media_test();
    for (label, prefer_hw) in [("software", false), ("hardware", true)] {
        let options = EncoderOptions {
            hardware: prefer_hw,
            ..EncoderOptions::default()
        };
        let mut enc = match MfVideoEncoder::open(settings(1920, 1080), options) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("{label}: SKIP ({e})");
                continue;
            }
        };
        let mut encode_time = Duration::ZERO;
        let mut packets = 0usize;
        for i in 0..120 {
            // Frame synthesis is excluded from the timing.
            let f = frame(1920, 1080, i);
            let t0 = Instant::now();
            packets += enc.encode(f).await.unwrap().len();
            encode_time += t0.elapsed();
        }
        let t0 = Instant::now();
        packets += enc.drain().await.unwrap().len();
        encode_time += t0.elapsed();
        let fps = 120.0 / encode_time.as_secs_f64();
        eprintln!(
            "BENCH {label}: backend='{}' hardware={} frames=120 packets={packets} time={:.3}s fps={fps:.1}",
            enc.backend_name(),
            enc.is_hardware(),
            encode_time.as_secs_f64()
        );
    }
}

/// A startup trial must leave the real stream clean: it starts at its first
/// frame with a keyframe and keeps every input (ADR-031).
#[test]
fn texture_route_keeps_every_frame_past_the_pool_size() {
    let _serial = crate::serial_media_test();
    let Ok(device) = crate::adapter::video_device(None) else {
        eprintln!("SKIP: no D3D11 video device");
        return;
    };
    let (w, h) = (1280, 720);
    let options = EncoderOptions {
        device: Some(device.clone()),
        ..EncoderOptions::default()
    };
    let Ok(mut enc) = MfVideoEncoder::open(settings(w, h), options) else {
        eprintln!("SKIP: no H.264 encoder");
        return;
    };
    if !enc.gpu_active() {
        eprintln!("SKIP: no texture route ({:?})", enc.active_route());
        return;
    }
    let texture =
        bgra_texture(&device, w, h, &synthetic(w as usize, h as usize, 3)).expect("texture");
    let step = Duration::from_nanos(33_333_333);
    let count = 5 * crate::gpu::POOL_SIZE;
    let mut packets = Vec::new();
    for i in 0..count {
        let pts = i64::try_from(step.as_nanos() * i as u128).expect("pts");
        packets.extend(
            enc.encode_gpu(&texture, w, h, pts, step)
                .expect("encode_gpu"),
        );
    }
    packets.extend(enc.drain_sync().expect("drain"));
    assert_eq!(
        packets.len(),
        count,
        "every input frame must yield one packet"
    );
    assert!(packets[0].is_keyframe);
    assert_eq!(packets[0].pts_ns, 0, "the trial leaves no frames behind");
    assert!(
        packets.windows(2).all(|p| p[0].pts_ns < p[1].pts_ns),
        "no reordering"
    );
    let config = enc.codec_config().expect("codec config");
    assert!(crate::bitstream::config_is_complete(Codec::H264, config));
}
