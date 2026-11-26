//! Library thumbnails: one small JPEG per clip, next to the `.mp4` with the
//! same stem (`<stem>.jpg`). No database column: the path is derived from
//! `file_path`. Old clips have none; the UI falls back to a glyph.

use std::path::{Path, PathBuf};

use otomachi_common::OtomachiError;

/// Width of the stored thumbnail (never upscaled).
pub const THUMB_WIDTH: u32 = 320;

/// A downscaled frame, packed BGR (3 bytes per pixel, no row padding).
#[derive(Debug, Clone)]
pub struct Thumbnail {
    pub bgr: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// `<stem>.jpg` beside the clip file (`.mp4` or `.clip`).
#[must_use]
pub fn thumbnail_path(clip: &Path) -> PathBuf {
    clip.with_extension("jpg")
}

/// Downscales a BGRA frame to [`THUMB_WIDTH`] wide by averaging a 3x3 grid of
/// samples per output pixel. Cheap: ~0.5M reads, run about once per 2 s.
/// Returns `None` when the buffer does not match `width * height * 4`.
#[must_use]
pub fn downscale_bgra(data: &[u8], width: u32, height: u32) -> Option<Thumbnail> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || data.len() < w * h * 4 {
        return None;
    }
    let tw = (THUMB_WIDTH as usize).min(w);
    let th = (h * tw / w).max(1);
    let mut bgr = Vec::with_capacity(tw * th * 3);
    for ty in 0..th {
        for tx in 0..tw {
            let mut sum = [0u32; 3];
            for sy in 0..3 {
                for sx in 0..3 {
                    // Sample centres of a 3x3 grid inside the source block.
                    let x = ((tx * 3 + sx) * 2 + 1) * w / (tw * 6);
                    let y = ((ty * 3 + sy) * 2 + 1) * h / (th * 6);
                    let i = (y.min(h - 1) * w + x.min(w - 1)) * 4;
                    for c in 0..3 {
                        sum[c] += u32::from(data[i + c]);
                    }
                }
            }
            bgr.extend(sum.map(|s| (s / 9) as u8));
        }
    }
    Some(Thumbnail {
        bgr,
        width: tw as u32,
        height: th as u32,
    })
}

/// Writes `thumb` as JPEG to `path` through `<path>.part` + rename.
///
/// # Errors
/// When the encoder or the file system fails; nothing is left at `path`.
pub fn write_thumbnail(path: &Path, thumb: &Thumbnail) -> Result<(), OtomachiError> {
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let result = encode_jpeg(&part, thumb).and_then(|()| {
        std::fs::rename(&part, path).map_err(|e| OtomachiError::Storage(e.to_string()))
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

#[cfg(windows)]
#[allow(unsafe_code)] // WIC COM calls
fn encode_jpeg(path: &Path, thumb: &Thumbnail) -> Result<(), OtomachiError> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR,
        IWICImagingFactory, WICBitmapEncoderNoCache,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::core::PCWSTR;

    let err = |e: windows::core::Error| OtomachiError::Media(format!("thumbnail JPEG: {e}"));
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let stride = thumb.width * 3;
    // SAFETY: plain COM calls; every pointer passed outlives the call.
    unsafe {
        // S_FALSE / RPC_E_CHANGED_MODE (already initialised on this thread) are fine.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(err)?;
        let stream = factory.CreateStream().map_err(err)?;
        stream
            .InitializeFromFilename(PCWSTR(wide.as_ptr()), 0x4000_0000) // GENERIC_WRITE
            .map_err(err)?;
        let encoder = factory
            .CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())
            .map_err(err)?;
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(err)?;
        let mut frame = None;
        encoder
            .CreateNewFrame(&mut frame, std::ptr::null_mut())
            .map_err(err)?;
        let frame = frame.ok_or_else(|| OtomachiError::Media("thumbnail: no frame".into()))?;
        frame.Initialize(None).map_err(err)?;
        frame.SetSize(thumb.width, thumb.height).map_err(err)?;
        let mut format = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut format).map_err(err)?;
        frame
            .WritePixels(thumb.height, stride, &thumb.bgr)
            .map_err(err)?;
        frame.Commit().map_err(err)?;
        encoder.Commit().map_err(err)?;
        // The stream closes when `stream` drops at the end of this scope.
    }
    Ok(())
}

#[cfg(not(windows))]
fn encode_jpeg(_path: &Path, _thumb: &Thumbnail) -> Result<(), OtomachiError> {
    Err(OtomachiError::Media("thumbnails need Windows (WIC)".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_is_the_stem_with_jpg() {
        assert_eq!(
            thumbnail_path(Path::new(r"C:\c\123_clip.mp4")),
            PathBuf::from(r"C:\c\123_clip.jpg")
        );
        assert_eq!(thumbnail_path(Path::new("a.clip")), PathBuf::from("a.jpg"));
    }

    #[test]
    fn downscale_keeps_aspect_and_never_upscales() {
        let big = vec![200u8; 1920 * 1080 * 4];
        let t = downscale_bgra(&big, 1920, 1080).unwrap();
        assert_eq!((t.width, t.height), (320, 180));
        assert_eq!(t.bgr.len(), 320 * 180 * 3);
        assert!(t.bgr.iter().all(|&b| b == 200));
        let small = downscale_bgra(&vec![0u8; 64 * 36 * 4], 64, 36).unwrap();
        assert_eq!((small.width, small.height), (64, 36));
        assert!(downscale_bgra(&[0; 10], 64, 36).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn writes_a_valid_jpeg_and_leaves_no_part() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.jpg");
        let t = downscale_bgra(&vec![90u8; 640 * 360 * 4], 640, 360).unwrap();
        write_thumbnail(&path, &t).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..3], [0xFF, 0xD8, 0xFF], "JPEG SOI");
        assert!(!dir.path().join("x.jpg.part").exists());
    }

    #[test]
    fn failed_write_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing").join("x.jpg");
        let t = downscale_bgra(&vec![0u8; 64 * 36 * 4], 64, 36).unwrap();
        assert!(write_thumbnail(&path, &t).is_err());
    }
}
