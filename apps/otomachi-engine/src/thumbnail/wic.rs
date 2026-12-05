//! JPEG encoding with the Windows Imaging Component.
#![allow(unsafe_code, reason = "WIC COM calls")]

use otomachi_common::OtomachiError;
use windows::Win32::Foundation::{HGLOBAL, RPC_E_CHANGED_MODE};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR,
    IWICBitmapEncoder, IWICBitmapFrameEncode, IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    IStream, STREAM_SEEK_END, STREAM_SEEK_SET,
};

use super::Thumbnail;

fn err(e: windows::core::Error) -> OtomachiError {
    OtomachiError::Media(format!("thumbnail JPEG: {e}"))
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balances this call's COM initialization on the same thread.
        unsafe { CoUninitialize() };
    }
}

/// A JPEG encoder writing to `stream`.
fn jpeg_encoder(
    factory: &IWICImagingFactory,
    stream: &IStream,
) -> Result<IWICBitmapEncoder, OtomachiError> {
    // SAFETY: valid GUID; no preferred vendor.
    let encoder = unsafe { factory.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null()) }
        .map_err(err)?;
    // SAFETY: the encoder keeps its own reference to the stream.
    unsafe { encoder.Initialize(stream, WICBitmapEncoderNoCache) }.map_err(err)?;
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

/// Encodes `thumb` into `encoder`'s stream.
fn write_jpeg(encoder: &IWICBitmapEncoder, thumb: &Thumbnail) -> Result<(), OtomachiError> {
    let frame = new_frame(encoder)?;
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

/// Everything written to a memory stream.
fn contents(stream: &IStream) -> Result<Vec<u8>, OtomachiError> {
    let mut length = 0u64;
    // SAFETY: seeking to the end reports the length.
    unsafe { stream.Seek(0, STREAM_SEEK_END, Some(&mut length)) }.map_err(err)?;
    // SAFETY: back to the start before reading.
    unsafe { stream.Seek(0, STREAM_SEEK_SET, None) }.map_err(err)?;
    let size =
        u32::try_from(length).map_err(|_| OtomachiError::Media("thumbnail: too large".into()))?;
    let mut bytes = vec![0u8; size as usize];
    let mut read = 0u32;
    // SAFETY: the buffer holds `size` bytes and `read` receives the count.
    unsafe { stream.Read(bytes.as_mut_ptr().cast(), size, Some(&mut read)) }
        .ok()
        .map_err(err)?;
    bytes.truncate(read as usize);
    Ok(bytes)
}

/// `thumb` as JPEG in memory.
///
/// # Errors
/// When the Windows Imaging Component fails.
pub fn jpeg_bytes(thumb: &Thumbnail) -> Result<Vec<u8>, OtomachiError> {
    // SAFETY: synchronous WIC work on the calling thread.
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let _apartment = if hr == RPC_E_CHANGED_MODE {
        None
    } else {
        hr.ok().map_err(err)?;
        Some(Apartment)
    };
    // SAFETY: COM is initialized and the factory is released before the apartment guard.
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(err)?;
    // SAFETY: a growable memory stream that frees itself on release.
    let stream = unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), true) }.map_err(err)?;
    write_jpeg(&jpeg_encoder(&factory, &stream)?, thumb)?;
    contents(&stream)
}

#[cfg(test)]
mod tests;
