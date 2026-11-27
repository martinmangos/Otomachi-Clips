//! End-to-end check for HEVC and AV1: real hardware encoder output ->
//! `Mp4Writer::new_with_codec` -> ffprobe/ffmpeg (ADR-021). Each codec is
//! skipped, with a printed reason, when this PC has no hardware encoder for it
//! or ffprobe/ffmpeg are not in PATH.
#![cfg(windows)]

use std::io::BufWriter;
use std::process::Command;
use std::time::{Duration, Instant};

use otomachi_capture::CapturedFrame;
use otomachi_common::Codec;
use otomachi_common::capture::FrameMeta;
use otomachi_encoder::VideoEncoder;
use otomachi_encoder_win::{EncoderSettings, MfVideoEncoder, list_video_encoders};
use otomachi_media::Mp4Writer;

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;
const FRAMES: usize = 60;
const FRAME_NS: i64 = 33_333_333;

fn tool_available(name: &str) -> bool {
    Command::new(name)
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Moving gradient so the encoder produces real inter-frame data.
fn frame(i: usize) -> CapturedFrame {
    let (w, h) = (WIDTH as usize, HEIGHT as usize);
    let mut data = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let o = (y * w + x) * 4;
            data[o] = ((x + i * 7) & 0xff) as u8;
            data[o + 1] = ((y * 2 + i * 3) & 0xff) as u8;
            data[o + 2] = ((x + y + i * 11) & 0xff) as u8;
            data[o + 3] = 255;
        }
    }
    CapturedFrame {
        meta: FrameMeta::new(
            Instant::now(),
            i as i64 * FRAME_NS,
            Duration::from_nanos(FRAME_NS as u64),
            false,
        ),
        data,
    }
}

async fn check(codec: Codec, ffprobe_name: &str) {
    let found = list_video_encoders(codec).unwrap_or_default();
    eprintln!("{codec:?} encoders: {found:?}");
    if !found.iter().any(|e| e.hardware) {
        eprintln!("SKIP {codec:?}: no hardware encoder MFT on this PC");
        return;
    }
    if !tool_available("ffprobe") || !tool_available("ffmpeg") {
        eprintln!("SKIP {codec:?}: ffprobe/ffmpeg not found in PATH");
        return;
    }
    let mut encoder = MfVideoEncoder::new(EncoderSettings {
        width: WIDTH,
        height: HEIGHT,
        fps: 30,
        bitrate_kbps: 2000,
        gop_frames: 30,
        codec,
    })
    .unwrap_or_else(|e| panic!("hardware {codec:?} listed but encoder failed: {e}"));

    let mut packets = Vec::new();
    for i in 0..FRAMES {
        packets.extend(encoder.encode(frame(i)).await.unwrap());
    }
    packets.extend(encoder.drain().await.unwrap());
    assert_eq!(packets.len(), FRAMES, "one packet per frame");
    assert!(packets[0].is_keyframe);

    // Read after encoding: some MFTs only expose it once they produce output.
    let config = encoder
        .codec_config()
        .expect("encoder must expose its codec config")
        .to_vec();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("real.mp4");
    let file = std::fs::File::create(&path).unwrap();
    let mut writer =
        Mp4Writer::new_with_codec(BufWriter::new(file), WIDTH, HEIGHT, codec, &config).unwrap();
    for p in &packets {
        writer
            .write_sample(&p.data, p.pts_ns, p.duration, p.is_keyframe)
            .unwrap();
    }
    writer.finish().unwrap();

    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_name,width,height,nb_frames",
            "-of",
            "compact",
        ])
        .arg(&path)
        .output()
        .unwrap();
    let probe_out = String::from_utf8_lossy(&probe.stdout);
    eprintln!("ffprobe {codec:?}: {}", probe_out.trim());
    assert!(
        probe.status.success(),
        "ffprobe failed: {}",
        String::from_utf8_lossy(&probe.stderr)
    );
    for expected in [
        format!("codec_name={ffprobe_name}"),
        "width=640".into(),
        "height=360".into(),
        "nb_frames=60".into(),
    ] {
        assert!(
            probe_out.contains(&expected),
            "ffprobe output lacks `{expected}`: {probe_out}"
        );
    }

    let decode = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&path)
        .args(["-f", "null", "-"])
        .output()
        .unwrap();
    let decode_err = String::from_utf8_lossy(&decode.stderr);
    assert!(decode.status.success(), "ffmpeg failed: {decode_err}");
    assert!(
        decode_err.trim().is_empty(),
        "ffmpeg reported errors: {decode_err}"
    );
}

/// One test for both: two hardware encoders created at once crash inside the Intel driver.
#[tokio::test]
async fn real_hevc_and_av1_muxed_to_mp4_are_accepted_by_ffprobe_and_ffmpeg() {
    check(Codec::Hevc, "hevc").await;
    check(Codec::Av1, "av1").await;
}
