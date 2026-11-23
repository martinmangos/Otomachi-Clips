//! Muxing utilities and MP4 container handling.
//!
//! - [`mp4::Mp4Writer`]: pure-Rust H.264/HEVC/AV1 → MP4 muxer (ISO/IEC 14496-12),
//!   driven directly by `EncodedPacket`-style data (Annex-B access units,
//!   nanosecond PTS). Used by the engine to export `.mp4` clips.
//! - [`annexb`], [`hevc`], [`av1`]: bitstream helpers and `avcC`/`hvcC`/`av1C` construction.
//! - [`Muxer`] / [`MockMuxer`]: the original generic trait, unchanged.

pub mod annexb;
pub mod av1;
pub mod hevc;
pub mod mp4;

pub use mp4::{AudioTrackConfig, Mp4Writer};

use async_trait::async_trait;
use clipcore_common::ClipCoreError;

/// The core trait for any muxing implementation (e.g., FFmpeg, MP4 muxer).
#[async_trait]
pub trait Muxer: Send + Sync {
    /// Initializes the muxer with the target output path and settings.
    async fn init(&mut self, output_path: &str) -> Result<(), ClipCoreError>;

    /// Writes a single encoded packet to the container.
    async fn write_packet(
        &mut self,
        packet: &[u8],
        pts: i64,
        duration_ns: u64,
    ) -> Result<(), ClipCoreError>;

    /// Finalizes the container, writing headers and closing the file.
    async fn finalize(&mut self) -> Result<(), ClipCoreError>;
}

/// A mock muxer for testing purposes.
pub struct MockMuxer {
    pub is_initialized: bool,
    pub packets_written: usize,
}

impl MockMuxer {
    pub fn new() -> Self {
        Self {
            is_initialized: false,
            packets_written: 0,
        }
    }
}

impl Default for MockMuxer {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Muxer for MockMuxer {
    async fn init(&mut self, _output_path: &str) -> Result<(), ClipCoreError> {
        self.is_initialized = true;
        Ok(())
    }

    async fn write_packet(
        &mut self,
        _packet: &[u8],
        _pts: i64,
        _duration_ns: u64,
    ) -> Result<(), ClipCoreError> {
        if !self.is_initialized {
            return Err(ClipCoreError::Media("Muxer not initialized".to_string()));
        }
        self.packets_written += 1;
        Ok(())
    }

    async fn finalize(&mut self) -> Result<(), ClipCoreError> {
        if !self.is_initialized {
            return Err(ClipCoreError::Media("Muxer not initialized".to_string()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_mock_muxer() {
        let mut muxer = MockMuxer::new();

        muxer.init("test.mp4").await.unwrap();
        assert!(muxer.is_initialized);

        muxer.write_packet(b"data", 0, 1000).await.unwrap();
        assert_eq!(muxer.packets_written, 1);

        muxer.finalize().await.unwrap();
    }
}
