//! Abstract encoder trait and encoding pipeline.

use async_trait::async_trait;
use clipcore_capture::CapturedFrame;
use clipcore_common::ClipCoreError;

/// The core trait for any encoder implementation (Media Foundation, FFmpeg, etc.).
#[async_trait]
pub trait Encoder: Send + Sync {
    /// Encodes a single captured frame into a compressed packet.
    async fn encode_frame(&mut self, frame: CapturedFrame) -> Result<Vec<u8>, ClipCoreError>;

    /// Flushes the encoder and returns any remaining encoded packets.
    async fn flush(&mut self) -> Result<Vec<Vec<u8>>, ClipCoreError>;
}

/// A mock implementation of the `Encoder` trait for testing and development on non-Windows platforms.
pub struct MockEncoder;

#[async_trait]
impl Encoder for MockEncoder {
    async fn encode_frame(&mut self, _frame: CapturedFrame) -> Result<Vec<u8>, ClipCoreError> {
        Ok(vec![0xDE, 0xAD, 0xBE, 0xEF])
    }

    async fn flush(&mut self) -> Result<Vec<Vec<u8>>, ClipCoreError> {
        Ok(vec![])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipcore_common::capture::FrameMeta;
    use std::time::Duration;

    #[tokio::test]
    async fn test_mock_encoder() {
        let mut encoder = MockEncoder;
        let frame = CapturedFrame {
            meta: FrameMeta::new(
                std::time::Instant::now(),
                0,
                Duration::from_millis(33),
                true,
            ),
            data: vec![0; 10],
        };

        let encoded = encoder.encode_frame(frame).await.unwrap();
        assert_eq!(encoded, vec![0xDE, 0xAD, 0xBE, 0xEF]);

        let flushed = encoder.flush().await.unwrap();
        assert!(flushed.is_empty());
    }
}
