//! JPEG encoding with the Windows Imaging Component.
#![allow(unsafe_code, reason = "WIC COM calls")]

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use otomachi_common::OtomachiError;
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR,
    IWICBitmapEncoder, IWICBitmapFrameEncode, IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, IStream,
    STREAM_SEEK_END, STREAM_SEEK_SET,
};
use windows::core::{Interface, PCWSTR};

use super::Thumbnail;

/// `GENERIC_WRITE`.
const GENERIC_WRITE: u32 = 0x4000_0000;

fn err(e: windows::core::Error) -> OtomachiError {
    OtomachiError::Media(format!("thumbnail JPEG: {e}"))
}

/// The imaging factory, with COM initialised on this thread.
fn imaging_factory() -> Result<IWICImagingFactory, OtomachiError> {
    // SAFETY: initializing COM; S_FALSE or RPC_E_CHANGED_MODE (already
    // initialised on this thread) are fine.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    // SAFETY: standard in-process COM activation.
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.map_err(err)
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

/// A stream that writes the file at `path`.
fn file_stream(factory: &IWICImagingFactory, path: &Path) -> Result<IStream, OtomachiError> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: plain factory call.
    let stream = unsafe { factory.CreateStream() }.map_err(err)?;
    // SAFETY: `wide` is NUL-terminated and outlives the call.
    unsafe { stream.InitializeFromFilename(PCWSTR(wide.as_ptr()), GENERIC_WRITE) }.map_err(err)?;
    stream.cast().map_err(err)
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

pub(super) fn encode_jpeg(path: &Path, thumb: &Thumbnail) -> Result<(), OtomachiError> {
    let factory = imaging_factory()?;
    let stream = file_stream(&factory, path)?;
    // The file closes when the encoder and the stream are dropped at the end.
    write_jpeg(&jpeg_encoder(&factory, &stream)?, thumb)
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
    let factory = imaging_factory()?;
    // SAFETY: a growable memory stream that frees itself on release.
    let stream = unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), true) }.map_err(err)?;
    write_jpeg(&jpeg_encoder(&factory, &stream)?, thumb)?;
    contents(&stream)
}
