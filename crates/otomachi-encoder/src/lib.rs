//! Abstract encoder trait and encoding pipeline.

use async_trait::async_trait;
use otomachi_capture::CapturedFrame;
use otomachi_common::OtomachiError;
use std::time::Duration;

/// The core trait for any encoder implementation (Media Foundation, FFmpeg, etc.).
#[async_trait]
pub trait Encoder: Send + Sync {
    /// Encodes a single captured frame into a compressed packet.
    async fn encode_frame(&mut self, frame: CapturedFrame) -> Result<Vec<u8>, OtomachiError>;

    /// Flushes the encoder and returns any remaining encoded packets.
    async fn flush(&mut self) -> Result<Vec<Vec<u8>>, OtomachiError>;
}

/// A mock implementation of the `Encoder` trait for testing and development on non-Windows platforms.
pub struct MockEncoder;

#[async_trait]
impl Encoder for MockEncoder {
    async fn encode_frame(&mut self, _frame: CapturedFrame) -> Result<Vec<u8>, OtomachiError> {
        Ok(vec![0xDE, 0xAD, 0xBE, 0xEF])
    }

    async fn flush(&mut self) -> Result<Vec<Vec<u8>>, OtomachiError> {
        Ok(vec![])
    }
}

/// One encoded video access unit (ADR-008). Time base: nanoseconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedPacket {
    /// Presentation timestamp in nanoseconds.
    pub pts_ns: i64,
    /// Duration of the packet.
    pub duration: Duration,
    /// Annex-B H.264 data.
    pub data: Vec<u8>,
    /// Whether this packet is a random access point (IDR).
    pub is_keyframe: bool,
}

/// One encoded audio access unit (AAC-LC, raw, no ADTS; ADR-012). Time base:
/// nanoseconds, same clock as [`EncodedPacket::pts_ns`] when both are muxed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedAudioPacket {
    /// Presentation timestamp in nanoseconds.
    pub pts_ns: i64,
    /// Duration of the packet (1024 samples per channel for AAC-LC).
    pub duration: Duration,
    /// One raw AAC frame (no ADTS header).
    pub data: Vec<u8>,
}

/// Video encoder producing timestamped packets (ADR-008).
///
/// A call to `encode` may return 0..N packets (encoder latency).
#[async_trait]
pub trait VideoEncoder: Send {
    /// Feeds one frame and returns any packets that became available.
    async fn encode(&mut self, frame: CapturedFrame) -> Result<Vec<EncodedPacket>, OtomachiError>;

    /// Drains the encoder and returns all remaining packets.
    async fn drain(&mut self) -> Result<Vec<EncodedPacket>, OtomachiError>;

    /// Codec configuration (SPS/PPS), if available.
    fn codec_config(&self) -> Option<&[u8]>;
}

/// Mock `VideoEncoder`: one packet per frame, keyframe every `keyframe_interval` frames.
pub struct MockVideoEncoder {
    keyframe_interval: u64,
    count: u64,
}

impl MockVideoEncoder {
    /// Creates a mock; an interval of 0 is treated as 1.
    #[must_use]
    pub fn new(keyframe_interval: u64) -> Self {
        Self {
            keyframe_interval: keyframe_interval.max(1),
            count: 0,
        }
    }
}

#[async_trait]
impl VideoEncoder for MockVideoEncoder {
    async fn encode(&mut self, frame: CapturedFrame) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let is_keyframe = self.count % self.keyframe_interval == 0;
        self.count += 1;
        Ok(vec![EncodedPacket {
            pts_ns: frame.meta.pts,
            duration: frame.meta.duration,
            data: vec![0, 0, 0, 1, 0xDE, 0xAD],
            is_keyframe,
        }])
    }

    async fn drain(&mut self) -> Result<Vec<EncodedPacket>, OtomachiError> {
        Ok(vec![])
    }

    fn codec_config(&self) -> Option<&[u8]> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use otomachi_common::capture::FrameMeta;

    #[tokio::test]
    async fn test_mock_video_encoder() {
        let mut enc = MockVideoEncoder::new(3);
        let mut flags = vec![];
        for i in 0..6 {
            let frame = CapturedFrame {
                meta: FrameMeta::new(
                    std::time::Instant::now(),
                    i * 33_000_000,
                    Duration::from_millis(33),
                    false,
                ),
                data: vec![0; 4],
            };
            let pkts = enc.encode(frame).await.unwrap();
            assert_eq!(pkts.len(), 1);
            assert_eq!(pkts[0].pts_ns, i * 33_000_000);
            flags.push(pkts[0].is_keyframe);
        }
        assert_eq!(flags, [true, false, false, true, false, false]);
        assert!(enc.drain().await.unwrap().is_empty());
        assert!(enc.codec_config().is_none());
    }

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
