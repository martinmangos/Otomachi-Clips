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

/// Downscales a BGRA frame to [`THUMB_WIDTH`] wide. Run about once per 2 s.
/// Returns `None` when the buffer does not match `width * height * 4`.
#[must_use]
pub fn downscale_bgra(data: &[u8], width: u32, height: u32) -> Option<Thumbnail> {
    downscale_to(data, width, height, THUMB_WIDTH)
}

/// Downscales a BGRA frame to `target_width` (never upscaled) by averaging a
/// 3x3 grid of samples per output pixel. Cheap: about nine reads per pixel out.
#[must_use]
pub fn downscale_to(data: &[u8], width: u32, height: u32, target_width: u32) -> Option<Thumbnail> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || data.len() < w * h * 4 {
        return None;
    }
    let tw = (target_width as usize).min(w);
    let th = (h * tw / w).max(1);
    let mut bgr = Vec::with_capacity(tw * th * 3);
    for (ty, tx) in (0..th).flat_map(|ty| (0..tw).map(move |tx| (ty, tx))) {
        let mut sum = [0u32; 3];
        // Sample centres of a 3x3 grid inside the source block.
        for (sy, sx) in (0..3).flat_map(|sy| (0..3).map(move |sx| (sy, sx))) {
            let x = ((tx * 3 + sx) * 2 + 1) * w / (tw * 6);
            let y = ((ty * 3 + sy) * 2 + 1) * h / (th * 6);
            let i = (y.min(h - 1) * w + x.min(w - 1)) * 4;
            sum = [0, 1, 2].map(|c| sum[c] + u32::from(data[i + c]));
        }
        bgr.extend(sum.map(|s| (s / 9) as u8));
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
mod wic;
#[cfg(windows)]
use wic::encode_jpeg;
#[cfg(windows)]
pub use wic::jpeg_bytes;

#[cfg(not(windows))]
/// # Errors
/// Always: JPEG needs the Windows Imaging Component.
pub fn jpeg_bytes(_thumb: &Thumbnail) -> Result<Vec<u8>, OtomachiError> {
    Err(OtomachiError::Media("thumbnails need Windows (WIC)".into()))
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

    #[cfg(windows)]
    #[test]
    fn encodes_a_jpeg_in_memory_at_the_asked_width() {
        let t = downscale_to(&vec![90u8; 1280 * 720 * 4], 1280, 720, 480).unwrap();
        assert_eq!((t.width, t.height), (480, 270));
        let bytes = jpeg_bytes(&t).unwrap();
        assert_eq!(&bytes[..3], [0xFF, 0xD8, 0xFF], "JPEG SOI");
        assert_eq!(&bytes[bytes.len() - 2..], [0xFF, 0xD9], "JPEG EOI");
    }

    #[test]
    fn failed_write_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing").join("x.jpg");
        let t = downscale_bgra(&vec![0u8; 64 * 36 * 4], 64, 36).unwrap();
        assert!(write_thumbnail(&path, &t).is_err());
    }
}
