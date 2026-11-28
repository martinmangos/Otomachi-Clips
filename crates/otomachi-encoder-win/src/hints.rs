//! What the drivers declare about their encoders (ADR-033). Reported by the
//! diagnostic; no decision rests on it, because the declarations are partial:
//! some drivers omit them or report a fixed value. The measurement decides.

use otomachi_common::Codec;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D12::{D3D12CreateDevice, ID3D12Device};
use windows::Win32::Graphics::Dxgi::IDXGIAdapter1;
use windows::Win32::Media::MediaFoundation::{
    D3D12_FEATURE_DATA_VIDEO_ENCODER_CODEC, D3D12_FEATURE_VIDEO_ENCODER_CODEC,
    D3D12_VIDEO_ENCODER_CODEC, ID3D12VideoDevice,
};
use windows::core::Interface;

/// `D3D12_VIDEO_ENCODER_CODEC` values. AV1 is newer than the bindings' names.
const CODECS: [(Codec, D3D12_VIDEO_ENCODER_CODEC); 3] = [
    (Codec::H264, D3D12_VIDEO_ENCODER_CODEC(0)),
    (Codec::Hevc, D3D12_VIDEO_ENCODER_CODEC(1)),
    (Codec::Av1, D3D12_VIDEO_ENCODER_CODEC(2)),
];

fn supports(video: &ID3D12VideoDevice, codec: D3D12_VIDEO_ENCODER_CODEC) -> bool {
    let mut data = D3D12_FEATURE_DATA_VIDEO_ENCODER_CODEC {
        NodeIndex: 0,
        Codec: codec,
        ..Default::default()
    };
    let size = size_of_val(&data) as u32;
    // SAFETY: `data` is the structure of this feature and `size` is its size.
    let query = unsafe {
        video.CheckFeatureSupport(
            D3D12_FEATURE_VIDEO_ENCODER_CODEC,
            (&raw mut data).cast(),
            size,
        )
    };
    query.is_ok() && data.IsSupported.as_bool()
}

/// The codecs the adapter's video engine encodes according to Direct3D 12.
/// `None` when the driver says nothing: no Direct3D 12 video encoding (Windows
/// 10, or an old driver) answers "no" to everything.
pub(crate) fn d3d12_encode_codecs(adapter: &IDXGIAdapter1) -> Option<Vec<Codec>> {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: valid adapter and out-pointer.
    unsafe { D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, &mut device) }.ok()?;
    let video: ID3D12VideoDevice = device?.cast().ok()?;
    let codecs: Vec<Codec> = CODECS
        .iter()
        .filter(|(_, id)| supports(&video, *id))
        .map(|(codec, _)| *codec)
        .collect();
    (!codecs.is_empty()).then_some(codecs)
}
