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

#[cfg(test)]
mod tests;
