//! End-to-end check of the MP4 with both tracks: real H.264 from `MfVideoEncoder`
//! and real AAC-LC from `AacEncoder`, muxed by `Mp4Writer` with the same
//! merge-by-pts the engine uses. Validated with ffprobe and ffmpeg (ADR-012).
//! Skipped (with a message) when ffprobe/ffmpeg are missing or no encoder MFT
//! is available.
#![cfg(windows)]

use std::io::BufWriter;
use std::process::Command;
use std::time::{Duration, Instant};

use otomachi_capture::CapturedFrame;
use otomachi_common::Codec;
use otomachi_common::capture::FrameMeta;
use otomachi_encoder::{EncodedAudioPacket, EncodedPacket, VideoEncoder};
use otomachi_encoder_win::{AacEncoder, EncoderSettings, MfVideoEncoder};
use otomachi_media::{AudioTrackConfig, Mp4Writer};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;
const FPS: u32 = 30;
const SECONDS: usize = 3;
const SAMPLE_RATE: u32 = 48_000;
const FRAME_NS: i64 = 33_333_333;

fn tool_available(name: &str) -> bool {
    Command::new(name)
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Moving gradient so the H.264 encoder produces real inter-frame data.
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

/// Interleaved stereo 440 Hz sine at half scale, `frames` frames long.
fn sine_stereo(frames: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|i| {
            let t = i as f64 / f64::from(SAMPLE_RATE);
            let s = (2.0 * std::f64::consts::PI * 440.0 * t).sin() as f32 * 0.5;
            [s, s]
        })
        .collect()
}

/// Decodes the first audio stream with ffmpeg to s16le and returns its RMS (0..1).
fn decoded_rms(path: &std::path::Path) -> f64 {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args([
            "-map", "0:a:0", "-f", "s16le", "-ac", "2", "-ar", "48000", "-",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "ffmpeg audio decode failed");
    let samples: Vec<f64> = out
        .stdout
        .chunks_exact(2)
        .map(|b| f64::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0)
        .collect();
    assert!(!samples.is_empty(), "no decoded audio");
    (samples.iter().map(|s| s * s).sum::<f64>() / samples.len() as f64).sqrt()
}

/// Duration in seconds of the first stream of `kind` ("v:0" or "a:0") per ffprobe.
fn stream_duration(path: &std::path::Path, selector: &str) -> f64 {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            selector,
            "-show_entries",
            "stream=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("no duration for {selector}: {out:?}"))
}

/// 3 s of H.264 at 30 fps and its parameter sets. `None` without an encoder.
async fn encode_video() -> Option<(Vec<EncodedPacket>, Vec<u8>)> {
    let settings = EncoderSettings {
        width: WIDTH,
        height: HEIGHT,
        fps: FPS,
        bitrate_kbps: 2000,
        gop_frames: FPS,
        codec: Codec::H264,
    };
    let mut video = match MfVideoEncoder::new(settings) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("SKIP: no H.264 MFT available: {e}");
            return None;
        }
    };
    let mut packets = Vec::new();
    for i in 0..SECONDS * FPS as usize {
        packets.extend(video.encode(frame(i)).await.unwrap());
    }
    packets.extend(video.drain().await.unwrap());
    // Read after encoding: some MFTs only expose it once they produce output.
    let config = video.codec_config().expect("SPS/PPS").to_vec();
    Some((packets, config))
}

/// The same 3 s of audio, in 10 ms blocks, and its AudioSpecificConfig.
/// `None` without an encoder.
fn encode_audio() -> Option<(Vec<EncodedAudioPacket>, Vec<u8>)> {
    let mut audio = match AacEncoder::new(SAMPLE_RATE, 2, 160_000) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("SKIP: no AAC MFT available: {e}");
            return None;
        }
    };
    let asc = audio.audio_specific_config();
    assert_eq!(asc, vec![0x11, 0x90], "AAC-LC 48 kHz stereo ASC");
    let pcm = sine_stereo(SAMPLE_RATE as usize * SECONDS);
    let block_frames = 480usize;
    let mut packets = Vec::new();
    for (n, chunk) in pcm.chunks(block_frames * 2).enumerate() {
        let pts = (n * block_frames) as i128 * 1_000_000_000 / i128::from(SAMPLE_RATE);
        packets.extend(audio.encode(chunk, pts as i64).unwrap());
    }
    packets.extend(audio.drain().unwrap());
    assert!(
        (140..=150).contains(&packets.len()),
        "3 s of AAC frames, got {}",
        packets.len()
    );
    Some((packets, asc))
}

/// Writes both tracks merged by pts, video first on ties (as the engine does).
fn mux(
    path: &std::path::Path,
    (video, codec_config): &(Vec<EncodedPacket>, Vec<u8>),
    (audio, asc): (&[EncodedAudioPacket], Vec<u8>),
) {
    let file = std::fs::File::create(path).unwrap();
    let mut writer = Mp4Writer::new(BufWriter::new(file), WIDTH, HEIGHT, codec_config).unwrap();
    writer
        .add_audio_track(AudioTrackConfig {
            sample_rate: SAMPLE_RATE,
            channels: 2,
            audio_specific_config: asc,
            average_bitrate: 160_000,
        })
        .unwrap();
    let (mut v, mut a) = (0usize, 0usize);
    while v < video.len() || a < audio.len() {
        let take_video =
            a >= audio.len() || (v < video.len() && video[v].pts_ns <= audio[a].pts_ns);
        if take_video {
            let p = &video[v];
            writer
                .write_sample(&p.data, p.pts_ns, p.duration, p.is_keyframe)
                .unwrap();
            v += 1;
        } else {
            let p = &audio[a];
            writer
                .write_audio_sample(&p.data, p.pts_ns, p.duration)
                .unwrap();
            a += 1;
        }
    }
    writer.finish().unwrap();
}

/// Both streams, in the expected codecs.
fn check_streams(path: &std::path::Path) {
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type,codec_name,sample_rate,channels",
            "-of",
            "compact",
        ])
        .arg(path)
        .output()
        .unwrap();
    let probe_out = String::from_utf8_lossy(&probe.stdout);
    eprintln!("ffprobe streams: {}", probe_out.trim());
    assert!(probe.status.success(), "ffprobe failed");
    for expected in [
        "codec_name=h264",
        "codec_name=aac",
        "codec_type=audio",
        "sample_rate=48000",
    ] {
        assert!(probe_out.contains(expected), "{probe_out}");
    }
    assert_eq!(probe_out.matches("codec_type=").count(), 2, "{probe_out}");
}

#[tokio::test]
async fn h264_and_aac_muxed_into_one_mp4_are_accepted_by_ffprobe_and_ffmpeg() {
    if !tool_available("ffprobe") || !tool_available("ffmpeg") {
        eprintln!("SKIP: ffprobe/ffmpeg not found in PATH");
        return;
    }
    let Some(video) = encode_video().await else {
        return;
    };
    let Some((audio, asc)) = encode_audio() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("av.mp4");
    mux(&path, &video, (&audio, asc));
    check_streams(&path);

    // A/V durations agree (AAC priming adds about one frame, far below 150 ms).
    let dv = stream_duration(&path, "v:0");
    let da = stream_duration(&path, "a:0");
    eprintln!(
        "durations: video {dv:.3} s, audio {da:.3} s, diff {:.1} ms",
        (dv - da).abs() * 1000.0
    );
    assert!(
        (dv - da).abs() < 0.150,
        "A/V duration mismatch: video {dv} audio {da}"
    );

    // The audio decodes to the sine (RMS of a 0.5-amplitude sine is ~0.354).
    let rms = decoded_rms(&path);
    eprintln!("decoded audio RMS: {rms:.3}");
    assert!(
        (0.2..0.5).contains(&rms),
        "decoded RMS {rms} is not the sine"
    );

    // Decoding both streams produces no errors.
    let decode = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&path)
        .args(["-f", "null", "-"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&decode.stderr);
    assert!(decode.status.success(), "ffmpeg failed: {stderr}");
    assert!(stderr.trim().is_empty(), "ffmpeg reported: {stderr}");
}
