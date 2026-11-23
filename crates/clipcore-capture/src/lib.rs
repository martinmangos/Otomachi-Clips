//! Abstract capture trait and frame types.

use async_trait::async_trait;
use clipcore_common::{CaptureSource, ClipCoreError, FrameMeta};
use std::time::Duration;

/// Represents a single captured frame.
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    /// Metadata associated with the frame.
    pub meta: FrameMeta,
    /// The raw compressed data of the frame.
    pub data: Vec<u8>,
}

/// The core trait for any capture implementation (Windows Graphics Capture, DXGI, etc.).
#[async_trait]
pub trait Capture: Send + Sync {
    /// Initializes the capture source and prepares it for capture.
    async fn start(&mut self) -> Result<(), ClipCoreError>;

    /// Stops the capture process and releases resources.
    async fn stop(&mut self) -> Result<(), ClipCoreError>;

    /// Retrieves the next available captured frame.
    /// Returns `Ok(None)` if the capture has ended.
    async fn next_frame(&mut self) -> Result<Option<CapturedFrame>, ClipCoreError>;

    /// Returns the configuration of the current capture source.
    fn get_source(&self) -> CaptureSource;
}

/// A mock implementation of the `Capture` trait for testing and development on non-Windows platforms.
pub struct MockCapture {
    source: CaptureSource,
    is_running: bool,
    frame_count: u64,
}

impl MockCapture {
    pub fn new(source: CaptureSource) -> Self {
        Self {
            source,
            is_running: false,
            frame_count: 0,
        }
    }
}

#[async_trait]
impl Capture for MockCapture {
    async fn start(&mut self) -> Result<(), ClipCoreError> {
        self.is_running = true;
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), ClipCoreError> {
        self.is_running = false;
        Ok(())
    }

    async fn next_frame(&mut self) -> Result<Option<CapturedFrame>, ClipCoreError> {
        if !self.is_running {
            return Ok(None);
        }

        self.frame_count += 1;

        // Simulate frame delay
        tokio::time::sleep(Duration::from_millis(16)).await;

        let meta = FrameMeta::new(
            std::time::Instant::now(),
            (self.frame_count as i64) * 33, // dummy PTS
            Duration::from_millis(33),
            self.frame_count % 30 == 0, // keyframe every 30 frames
        );

        Ok(Some(CapturedFrame {
            meta,
            data: vec![0xDE, 0xAD, 0xBE, 0xEF], // dummy data
        }))
    }

    fn get_source(&self) -> CaptureSource {
        self.source.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipcore_common::CaptureSource;

    #[tokio::test]
    async fn test_mock_capture_lifecycle() {
        let source = CaptureSource::Monitor {
            id: 0,
            name: "Test Monitor".to_string(),
        };
        let mut capture = MockCapture::new(source.clone());

        assert!(!capture.is_running);

        capture.start().await.unwrap();
        assert!(capture.is_running);

        let frame = capture
            .next_frame()
            .await
            .unwrap()
            .expect("Should have a frame");
        assert_eq!(frame.data, vec![0xDE, 0xAD, 0xBE, 0xEF]);
        assert!(frame.meta.is_keyframe || !frame.meta.is_keyframe); // just checking it exists

        capture.stop().await.unwrap();
        assert!(!capture.is_running);

        let frame_after_stop = capture.next_frame().await.unwrap();
        assert!(frame_after_stop.is_none());

        assert_eq!(capture.get_source(), source);
    }
}
