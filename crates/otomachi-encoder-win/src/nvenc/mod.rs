//! Direct NVENC (Video Codec SDK) encoder, ADR-030.
//!
//! `nvEncodeAPI64.dll` ships with the NVIDIA driver and is loaded at run time
//! ([`Api::load`]): on a machine without it every entry point reports "not
//! available" instead of failing to start. [`probe`] lists what an adapter can
//! encode; [`NvencEncoder`] encodes NV12 textures of the same D3D11 device in
//! synchronous mode (one `nvEncEncodePicture` + `nvEncLockBitstream` per frame).

mod api;
mod encoder;
pub mod sys;

pub use api::{Api, Caps, CodecCaps, probe};
pub use encoder::{NvencConfig, NvencEncoder};

/// Frames kept in flight by the synchronous NVENC path (`OTOMACHI_NVENC_DEPTH`).
pub(crate) fn depth() -> usize {
    std::env::var("OTOMACHI_NVENC_DEPTH")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(crate::gpu::NVENC_POOL_SIZE)
        .clamp(1, 4)
}

#[cfg(test)]
mod tests;
