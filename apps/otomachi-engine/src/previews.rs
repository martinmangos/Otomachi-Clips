//! Pictures of what can be recorded, for the source picker.
//!
//! The source being recorded reuses the frame the pipeline already keeps; any
//! other one gets a capture of a single frame. Neither holds the service lock
//! while capturing, so recording and the rest of the IPC are not delayed.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use tokio::sync::{Mutex, Semaphore};

use crate::service::EngineService;
use crate::thumbnail::Thumbnail;

/// Width of a preview captured for the picker (never upscaled).
const PREVIEW_WIDTH: u32 = 480;
/// Captures running at once: each one opens a capture session.
static CAPTURES: Semaphore = Semaphore::const_new(2);

/// A base64 JPEG of `source_id`, or `None` when it cannot be pictured (not
/// running, minimized, protected).
pub async fn preview(service: &Arc<Mutex<EngineService>>, source_id: &str) -> Option<String> {
    let (live, real) = {
        let service = service.lock().await;
        (
            service.live_thumbnail(source_id),
            service.has_real_pipeline(),
        )
    };
    let thumbnail = match live {
        Some(thumbnail) => thumbnail,
        None if real => capture(source_id.to_string()).await?,
        None => return None,
    };
    let jpeg = tokio::task::spawn_blocking(move || crate::thumbnail::jpeg_bytes(&thumbnail))
        .await
        .ok()?
        .map_err(|error| tracing::debug!(%error, "preview not encoded"))
        .ok()?;
    Some(STANDARD.encode(jpeg))
}

#[cfg(windows)]
async fn capture(source_id: String) -> Option<Thumbnail> {
    let _permit = CAPTURES.acquire().await.ok()?;
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || runtime.block_on(one_frame(&source_id)))
        .await
        .ok()?
}

#[cfg(not(windows))]
async fn capture(_source_id: String) -> Option<Thumbnail> {
    let _permit = CAPTURES.acquire().await.ok()?;
    None
}

/// Opens a capture of `source_id` just long enough to get one frame.
#[cfg(windows)]
async fn one_frame(source_id: &str) -> Option<Thumbnail> {
    use std::time::{Duration, Instant};

    use otomachi_capture::Capture;
    use otomachi_capture_win::WgcCapture;

    /// A window that draws nothing within this time has no picture to give.
    const WAIT: Duration = Duration::from_millis(1500);

    let source = crate::pipeline::peek_source(source_id)
        .map_err(|error| tracing::debug!(%error, source = source_id, "no preview"))
        .ok()?;
    let mut capture = WgcCapture::new(source);
    capture.start().await.ok()?;
    let deadline = Instant::now() + WAIT;
    let thumbnail = loop {
        match capture.next_frame().await {
            Ok(Some(frame)) => {
                break capture.frame_size().and_then(|(width, height)| {
                    crate::thumbnail::downscale_to(&frame.data, width, height, PREVIEW_WIDTH)
                });
            }
            // No new frame yet.
            Err(_) if Instant::now() < deadline => {}
            Ok(None) | Err(_) => break None,
        }
    };
    let _ = capture.stop().await;
    thumbnail
}

#[cfg(test)]
mod tests {
    use super::*;
    use otomachi_common::EngineConfig;

    #[tokio::test]
    async fn the_simulated_engine_has_no_pictures() {
        let dir = tempfile::tempdir().unwrap();
        let service = EngineService::new(EngineConfig::default(), dir.path()).unwrap();
        let service = Arc::new(Mutex::new(service));
        assert_eq!(preview(&service, "monitor:0").await, None);
    }
}
