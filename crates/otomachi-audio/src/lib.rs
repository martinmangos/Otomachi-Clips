//! WASAPI audio capture for OtomachiClips (Windows only).
//!
//! Capture model (ADR-011):
//!
//! - **Shared mode** (`AUDCLNT_SHAREMODE_SHARED`): the Windows audio engine mixes
//!   and delivers the device mix format. Exclusive mode is never used, so the
//!   user's audio is not blocked.
//! - **Output format**: always interleaved `f32`. We first request 48 kHz stereo
//!   `f32` with `AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | SRC_DEFAULT_QUALITY`. If the
//!   device rejects it, we use the mix format and convert on the CPU (PCM 16/32
//!   bits or 32-bit float). Check [`AudioCapture::format`] for the real format.
//! - **Loopback**: [`AudioSource::SystemLoopback`] opens the default render
//!   endpoint with `AUDCLNT_STREAMFLAGS_LOOPBACK`, capturing what is played
//!   through the speakers. [`AudioSource::Device`] uses the endpoint's data flow
//!   to decide whether loopback applies (render endpoint → loopback).
//! - **Threading**: each capture owns a thread that does all COM work. It waits
//!   on an event (`AUDCLNT_STREAMFLAGS_EVENTCALLBACK`) with a 100 ms timeout so
//!   [`AudioCapture::stop`] takes effect quickly, then drains packets and sends
//!   them through a bounded channel. If the consumer falls behind, chunks are
//!   dropped and counted in the logs.
//! - **Silence**: loopback delivers no packets while the render endpoint is idle.
//!   This crate does **not** synthesise silence. A gap in `pts_ns` is the signal
//!   for the consumer to insert silence if it needs continuity.
//! - **Clock**: `pts_ns` is the timestamp of the first frame of each chunk, taken
//!   from the QPC position returned by `IAudioCaptureClient::GetBuffer` (100 ns
//!   units, converted to ns). It is in the `QueryPerformanceCounter` domain, not
//!   the capture thread's clock. [`qpc_now_ns`] reads the same clock.
#![cfg(windows)]
// WASAPI / COM are only reachable through FFI; every `unsafe` block carries a
// `// SAFETY:` justification.
#![allow(unsafe_code, reason = "WASAPI and COM are only reachable through FFI")]

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

mod capture;
mod com;
mod devices;
mod wave;

pub use capture::AudioCapture;
pub use devices::list_devices;

/// Current `QueryPerformanceCounter` time in nanoseconds.
///
/// This is the clock of [`AudioChunk::pts_ns`]. Video pipelines use it to place
/// their time origin on the same clock as the audio. Returns 0 if the counter
/// is unavailable (it is on every supported Windows version).
#[must_use]
pub fn qpc_now_ns() -> i64 {
    let mut count = 0i64;
    let mut frequency = 0i64;
    // SAFETY: the out-pointer references a valid local.
    let counted = unsafe { QueryPerformanceCounter(&mut count) }.is_ok();
    // SAFETY: as above.
    let rated = unsafe { QueryPerformanceFrequency(&mut frequency) }.is_ok();
    if !counted || !rated || frequency <= 0 {
        return 0;
    }
    let ns = i128::from(count) * 1_000_000_000 / i128::from(frequency);
    i64::try_from(ns).unwrap_or(i64::MAX)
}

/// Data flow used when enumerating endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    /// Output endpoints (speakers, headphones). Used for loopback.
    Render,
    /// Input endpoints (microphones).
    Capture,
}

/// Endpoint description returned by [`list_devices`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    /// Endpoint ID (`IMMDevice::GetId`). Stable across sessions; usable with [`AudioSource::Device`].
    pub id: String,
    /// Friendly name (`PKEY_Device_FriendlyName`).
    pub name: String,
    /// `true` when this is the default endpoint (role `eConsole`) for its data flow.
    pub is_default: bool,
}

/// What to capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioSource {
    /// Default render endpoint in loopback mode (what the system plays).
    SystemLoopback,
    /// Default capture endpoint (microphone).
    Microphone,
    /// A specific endpoint by ID. Render endpoints are captured in loopback mode,
    /// capture endpoints directly.
    Device(String),
}

/// Format of the samples delivered by [`AudioCapture`].
///
/// Samples are always interleaved `f32` in `[-1.0, 1.0]` (nominal range).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFormat {
    /// Sampling rate in Hz.
    pub sample_rate: u32,
    /// Number of interleaved channels.
    pub channels: u16,
}

/// A block of interleaved `f32` samples from a single WASAPI packet.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioChunk {
    /// Timestamp of the first frame in nanoseconds (QPC domain, see crate docs).
    pub pts_ns: i64,
    /// Sampling rate in Hz (same as [`AudioFormat::sample_rate`]).
    pub sample_rate: u32,
    /// Channels (same as [`AudioFormat::channels`]).
    pub channels: u16,
    /// Interleaved samples. `samples.len()` is a multiple of `channels`.
    pub samples: Vec<f32>,
}
