//! Windows video and audio encoders on Media Foundation.
//!
//! [`MfVideoEncoder`] is an H.264 / HEVC / AV1 encoder (ADR-021) implementing
//! the `VideoEncoder` contract of ADR-008: PTS in nanoseconds, Annex-B output
//! for H.264/HEVC and OBU temporal units for AV1, and `codec_config()` =
//! SPS/PPS, VPS/SPS/PPS or the AV1 sequence header.
//!
//! Route selection (ADR-031): the capture device's adapter ranks the hardware
//! MFTs. Texture routes come before system-memory ones and software H.264 is
//! last. A route is used only after it passes a startup trial. [`diagnose`]
//! reports what every route does on the PC it runs on, and [`probe_codec`]
//! measures which one each codec should use (ADR-033).
//!
//! Colour conversion is BT.709, limited (studio) range: on the GPU with the
//! D3D11 video processor (ADR-026), otherwise on the CPU.
#![cfg(windows)]
// Media Foundation, DXGI and D3D11 are only reachable through FFI; every
// `unsafe` block carries a `// SAFETY:` justification (enforced by lint).
#![allow(
    unsafe_code,
    reason = "Media Foundation, DXGI and D3D11 are only reachable through FFI"
)]

mod aac;
mod adapter;
mod bitstream;
mod capability;
mod color;
mod diagnose;
mod encoder;
pub mod fault;
mod gpu;
mod hints;
mod inventory;
mod ladder;
mod measure;
mod mf;
mod settings;
mod system;

pub use aac::{AAC_FRAME_SAMPLES, AacEncoder};
pub use adapter::{Adapter, AdapterLuid, GpuPair, gpu_pair, list_adapters, video_device};
pub use capability::{CodecCapability, ProbeStep, probe_codec, sustains};
pub use diagnose::{DiagnoseOptions, Report, diagnose};
pub use encoder::{ActiveRoute, MfVideoEncoder, PreparedFrame, Rejection};
pub use gpu::{ReadFrame, Readback};
pub use inventory::{EncoderInfo, list_video_encoders};
pub use ladder::{Route, RouteId, RoutePreference};
pub use measure::Throughput;
pub use settings::{EncoderOptions, EncoderSettings};
pub use system::windows_build;

/// Media Foundation tests run one at a time: creating several hardware encoders
/// at once in one process crashes inside the Intel driver
/// (`mfx_media_merit_64.dll`, access violation in about half of the parallel
/// runs on Intel UHD). The engine never has more than one video encoder.
#[cfg(test)]
pub(crate) fn serial_media_test() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    // A failed test poisons the lock; the others still run.
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
