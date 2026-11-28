//! End-to-end check: real H.264 from `MfVideoEncoder` -> `Mp4Writer` -> ffprobe
//! and ffmpeg. Skipped (with a message) when ffprobe/ffmpeg are not in PATH or
//! no H.264 encoder MFT is available.
#![cfg(windows)]

use std::io::BufWriter;
use std::process::Command;
use std::time::{Duration, Instant};

use otomachi_capture::CapturedFrame;
use otomachi_common::Codec;
use otomachi_common::capture::FrameMeta;
use otomachi_encoder::VideoEncoder;
use otomachi_encoder_win::{EncoderSettings, MfVideoEncoder};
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

#[tokio::test]
async fn real_h264_muxed_to_mp4_is_accepted_by_ffprobe_and_ffmpeg() {
    if !tool_available("ffprobe") || !tool_available("ffmpeg") {
        eprintln!("SKIP: ffprobe/ffmpeg not found in PATH");
        return;
    }
    let settings = EncoderSettings {
        width: WIDTH,
        height: HEIGHT,
        fps: 30,
        bitrate_kbps: 2000,
        gop_frames: 30,
        codec: Codec::H264,
    };
    let mut encoder = match MfVideoEncoder::new(settings) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("SKIP: no H.264 MFT available: {e}");
            return;
        }
    };

    let mut packets = Vec::new();
    for i in 0..FRAMES {
        packets.extend(encoder.encode(frame(i)).await.unwrap());
    }
    packets.extend(encoder.drain().await.unwrap());
    assert_eq!(
        packets.len(),
        FRAMES,
        "encoder must emit one packet per frame"
    );
    assert!(packets[0].is_keyframe);

    // Read after encoding: some MFTs only expose it once they produce output.
    let config = encoder
        .codec_config()
        .expect("encoder must expose SPS/PPS")
        .to_vec();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("real.mp4");
    let file = std::fs::File::create(&path).unwrap();
    let mut writer = Mp4Writer::new(BufWriter::new(file), WIDTH, HEIGHT, &config).unwrap();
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
    eprintln!("ffprobe: {}", probe_out.trim());
    assert!(
        probe.status.success(),
        "ffprobe failed: {}",
        String::from_utf8_lossy(&probe.stderr)
    );
    for expected in ["codec_name=h264", "width=640", "height=360", "nb_frames=60"] {
        assert!(
            probe_out.contains(expected),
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
