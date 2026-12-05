//! The replay window across stream changes (ADR-031 §6).
//!
//! A clip has one video description. When a new stream is not compatible with
//! the packets already buffered (resolution, codec or parameter sets changed),
//! those packets are retired with their own description, so they can still be
//! saved. A save exports one generation only.

use std::sync::Arc;
use std::time::{Duration, Instant};

use otomachi_common::Codec;
use otomachi_replay::{CompressedPacket, ReplayBuffer};

/// What a decoder needs to know about a run of packets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StreamDescription {
    pub(super) codec: Codec,
    pub(super) resolution: (u32, u32),
    /// Parameter sets (SPS/PPS, VPS/SPS/PPS or the AV1 sequence header).
    pub(super) codec_config: Option<Vec<u8>>,
}

/// The packets of a replaced stream.
pub(super) struct RetiredStream {
    pub(super) description: StreamDescription,
    pub(super) replay: ReplayBuffer,
    pub(super) retired_at: Instant,
}

impl RetiredStream {
    /// Once older than the longest window a save can ask for, nothing in it can
    /// be part of a clip.
    pub(super) fn expired(&self, longest_window: Duration) -> bool {
        self.retired_at.elapsed() > longest_window
    }
}

/// Seconds of video in `packets`.
pub(super) fn video_duration(packets: &[Arc<CompressedPacket>]) -> Duration {
    packets.iter().map(|p| p.duration).sum()
}

/// Of two retired candidates, the one holding more video. An expired one
/// never wins.
pub(super) fn keep_longer(
    previous: Option<RetiredStream>,
    next: RetiredStream,
    longest_window: Duration,
) -> RetiredStream {
    let length = |r: &RetiredStream| r.replay.len();
    match previous {
        Some(old) if !old.expired(longest_window) && length(&old) > length(&next) => old,
        _ => next,
    }
}
