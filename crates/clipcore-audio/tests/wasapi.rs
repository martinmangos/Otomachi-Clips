#![cfg(windows)]
//! WASAPI integration tests. They need the Windows audio service. Tests that
//! need a specific kind of endpoint skip (print and return) when none exists.

use std::time::{Duration, Instant};

use clipcore_audio::{
    AudioCapture, AudioChunk, AudioFormat, AudioSource, DeviceKind, list_devices,
};
use std::sync::mpsc::{Receiver, RecvTimeoutError};

/// Collects chunks for `window`, then returns them.
fn collect_for(rx: &Receiver<AudioChunk>, window: Duration) -> Vec<AudioChunk> {
    let deadline = Instant::now() + window;
    let mut chunks = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining.min(Duration::from_millis(50))) {
            Ok(chunk) => chunks.push(chunk),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    chunks
}

/// Checks the invariants every chunk must satisfy, and returns the total frame count.
fn assert_chunks_valid(chunks: &[AudioChunk], format: AudioFormat) -> usize {
    let mut frames = 0;
    let mut last_pts = i64::MIN;
    for chunk in chunks {
        assert_eq!(chunk.sample_rate, format.sample_rate);
        assert_eq!(chunk.channels, format.channels);
        let channels = usize::from(chunk.channels);
        assert_eq!(chunk.samples.len() % channels, 0, "partial frame in chunk");
        assert!(
            chunk.samples.iter().all(|s| s.is_finite()),
            "non-finite sample"
        );
        assert!(chunk.pts_ns >= last_pts, "pts went backwards");
        last_pts = chunk.pts_ns;
        frames += chunk.samples.len() / channels;
    }
    frames
}

#[test]
fn render_devices_are_listed() {
    let devices = list_devices(DeviceKind::Render).expect("enumerate render endpoints");
    eprintln!("render devices: {devices:#?}");
    assert!(!devices.is_empty(), "expected at least one output endpoint");
    assert!(
        devices.iter().all(|d| !d.id.is_empty()),
        "every endpoint must have an ID"
    );
}

#[test]
fn capture_devices_can_be_listed() {
    let devices = list_devices(DeviceKind::Capture).expect("enumerate capture endpoints");
    eprintln!("capture devices: {devices:#?}");
}

#[test]
fn loopback_captures_one_second_and_stops_cleanly() {
    let renders = list_devices(DeviceKind::Render).expect("enumerate render endpoints");
    if renders.is_empty() {
        eprintln!("skip: no render endpoint available");
        return;
    }

    let (mut capture, rx) =
        AudioCapture::start(AudioSource::SystemLoopback).expect("start loopback capture");
    let format = capture.format();
    eprintln!("loopback format: {format:?}");
    assert!(format.sample_rate > 0, "sample rate must be positive");
    assert!(format.channels > 0, "channel count must be positive");

    // Silence produces no packets on loopback, so zero chunks is a valid outcome.
    let chunks = collect_for(&rx, Duration::from_secs(1));
    let frames = assert_chunks_valid(&chunks, format);
    eprintln!("loopback: {} chunks, {frames} frames in ~1 s", chunks.len());

    capture.stop().expect("stop loopback capture");

    // The thread has exited: the receiver drains what is left and then disconnects.
    let mut trailing = Vec::new();
    while let Ok(chunk) = rx.recv_timeout(Duration::from_secs(5)) {
        trailing.push(chunk);
    }
    assert_chunks_valid(&trailing, format);
    assert!(
        matches!(
            rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ),
        "receiver must report disconnection after stop"
    );

    // A second stop is a no-op.
    capture.stop().expect("second stop is a no-op");
}

#[test]
fn device_id_of_default_render_endpoint_opens_in_loopback() {
    let renders = list_devices(DeviceKind::Render).expect("enumerate render endpoints");
    let Some(default) = renders.iter().find(|d| d.is_default).or(renders.first()) else {
        eprintln!("skip: no render endpoint available");
        return;
    };
    eprintln!("opening {} by id", default.name);

    let (mut capture, rx) = AudioCapture::start(AudioSource::Device(default.id.clone()))
        .expect("start capture by endpoint id");
    let format = capture.format();
    assert!(format.sample_rate > 0 && format.channels > 0);
    let chunks = collect_for(&rx, Duration::from_millis(300));
    assert_chunks_valid(&chunks, format);
    capture.stop().expect("stop");
}

#[test]
fn unknown_device_id_is_an_error_not_a_panic() {
    let result = AudioCapture::start(AudioSource::Device("clipcore-no-such-endpoint".to_owned()));
    assert!(result.is_err(), "unknown endpoint ID must fail to start");
}

#[test]
fn microphone_captures_when_a_capture_endpoint_exists() {
    let captures = list_devices(DeviceKind::Capture).expect("enumerate capture endpoints");
    if captures.is_empty() {
        eprintln!("skip: no capture endpoint available");
        return;
    }

    let (mut capture, rx) =
        AudioCapture::start(AudioSource::Microphone).expect("start microphone capture");
    let format = capture.format();
    eprintln!("microphone format: {format:?}");
    assert!(format.sample_rate > 0 && format.channels > 0);

    // Whether packets arrive depends on the driver; zero chunks is not an error.
    let chunks = collect_for(&rx, Duration::from_millis(500));
    assert_chunks_valid(&chunks, format);
    eprintln!("microphone: {} chunks in ~0.5 s", chunks.len());
    capture.stop().expect("stop microphone capture");
}
