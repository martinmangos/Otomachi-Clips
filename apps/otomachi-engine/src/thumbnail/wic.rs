//! JPEG encoding with the Windows Imaging Component.
#![allow(unsafe_code, reason = "WIC COM calls")]

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use otomachi_common::OtomachiError;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR,
    IWICBitmapEncoder, IWICBitmapFrameEncode, IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::PCWSTR;

use super::Thumbnail;

/// `GENERIC_WRITE`.
const GENERIC_WRITE: u32 = 0x4000_0000;

fn err(e: windows::core::Error) -> OtomachiError {
    OtomachiError::Media(format!("thumbnail JPEG: {e}"))
}

/// An encoder writing a JPEG file at `path`.
fn jpeg_encoder(path: &Path) -> Result<IWICBitmapEncoder, OtomachiError> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: initializing COM; S_FALSE or RPC_E_CHANGED_MODE (already
    // initialised on this thread) are fine.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    // SAFETY: standard in-process COM activation.
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(err)?;
    // SAFETY: plain factory call.
    let stream = unsafe { factory.CreateStream() }.map_err(err)?;
    // SAFETY: `wide` is NUL-terminated and outlives the call.
    unsafe { stream.InitializeFromFilename(PCWSTR(wide.as_ptr()), GENERIC_WRITE) }.map_err(err)?;
    // SAFETY: valid GUID; no preferred vendor.
    let encoder = unsafe { factory.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null()) }
        .map_err(err)?;
    // SAFETY: the encoder keeps its own reference to the stream.
    unsafe { encoder.Initialize(&stream, WICBitmapEncoderNoCache) }.map_err(err)?;
    Ok(encoder)
}

fn new_frame(encoder: &IWICBitmapEncoder) -> Result<IWICBitmapFrameEncode, OtomachiError> {
    let mut frame = None;
    // SAFETY: valid out-pointer; no property bag wanted.
    unsafe { encoder.CreateNewFrame(&mut frame, std::ptr::null_mut()) }.map_err(err)?;
    let frame = frame.ok_or_else(|| OtomachiError::Media("thumbnail: no frame".into()))?;
    // SAFETY: initializing a new frame with default options.
    unsafe { frame.Initialize(None) }.map_err(err)?;
    Ok(frame)
}

pub(super) fn encode_jpeg(path: &Path, thumb: &Thumbnail) -> Result<(), OtomachiError> {
    // The stream closes when the encoder is dropped at the end.
    let encoder = jpeg_encoder(path)?;
    let frame = new_frame(&encoder)?;
    // SAFETY: plain setter on an initialized frame.
    unsafe { frame.SetSize(thumb.width, thumb.height) }.map_err(err)?;
    let mut format = GUID_WICPixelFormat24bppBGR;
    // SAFETY: in/out GUID of a valid local.
    unsafe { frame.SetPixelFormat(&mut format) }.map_err(err)?;
    // SAFETY: `bgr` holds `height` rows of `width * 3` bytes.
    unsafe { frame.WritePixels(thumb.height, thumb.width * 3, &thumb.bgr) }.map_err(err)?;
    // SAFETY: committing the frame, then the encoder.
    unsafe { frame.Commit() }.map_err(err)?;
    // SAFETY: as above.
    unsafe { encoder.Commit() }.map_err(err)
}
