//! # otomachi-replay
//!
//! Circular compressed replay buffer with time-range selection, eviction,
//! and snapshot/export logic. Designed for pre-roll capture (e.g., 60s retroactive).
//!
//! ## Design
//!
//! The ring grows on demand up to its packet limit. Consumers can borrow a
//! range for immediate export or request an owned snapshot.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

// ─── Types ──────────────────────────────────────────────────────────────────

/// A serializable timestamp wrapper around `Instant` (stored as nanoseconds since epoch).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Timestamp(u64);

impl Timestamp {
    pub fn now() -> Self {
        use std::time::SystemTime;
        let result: Result<u64, _> = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64);
        match result {
            Ok(n) => Self(n),
            Err(_) => Self(0),
        }
    }

    pub fn to_instant(&self) -> Instant {
        // Approximate: convert via SystemTime → now() as bridge
        use std::time::{Duration, Instant};
        let now = Instant::now();
        let elapsed_since_epoch = now.elapsed().as_nanos() as u64;
        let diff = self.0.saturating_sub(elapsed_since_epoch);
        now + Duration::from_nanos(diff)
    }

    /// Convert an `Instant` to a `Timestamp`. Uses the current wall-clock as bridge,
    /// so it is approximate but sufficient for ordering comparisons.
    pub fn from_instant(instant: Instant) -> Self {
        let now = Timestamp::now();
        match Instant::now().checked_duration_since(instant) {
            // `instant` is in the past: it happened `elapsed` ago.
            Some(elapsed) => Self(now.0.saturating_sub(elapsed.as_nanos() as u64)),
            // `instant` is in the future: it happens in `ahead` from now.
            None => Self(now.0.saturating_add(
                instant.saturating_duration_since(Instant::now()).as_nanos() as u64,
            )),
        }
    }

    pub fn as_nanos(&self) -> u64 {
        self.0
    }

    /// Build a timestamp from a raw nanosecond value.
    pub const fn from_nanos(nanos: u64) -> Self {
        Self(nanos)
    }

    /// Subtract another timestamp, saturating at zero.
    pub fn saturating_sub(self, other: Self) -> Self {
        Self(self.0.saturating_sub(other.0))
    }
}

impl std::fmt::Display for Timestamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ns", self.0)
    }
}

impl std::ops::Add<Timestamp> for Timestamp {
    type Output = Timestamp;
    fn add(self, rhs: Timestamp) -> Timestamp {
        Timestamp(self.0 + rhs.0)
    }
}

impl std::ops::Sub<Timestamp> for Timestamp {
    type Output = Timestamp;
    fn sub(self, rhs: Timestamp) -> Timestamp {
        Timestamp(self.0 - rhs.0)
    }
}

/// A single compressed video packet stored in the replay buffer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompressedPacket {
    /// Monotonic capture timestamp (high-resolution).
    pub timestamp: Timestamp,
    /// Presentation timestamp in encoder timebase.
    pub pts: i64,
    /// Duration of this frame in the same timebase.
    pub duration: Duration,
    /// Raw compressed bytes (H.264 NAL unit or similar).
    pub data: Vec<u8>,
    /// Whether this is a keyframe (random access point).
    pub is_keyframe: bool,
}

impl CompressedPacket {
    pub fn new(
        timestamp: Instant,
        pts: i64,
        duration: Duration,
        data: Vec<u8>,
        is_keyframe: bool,
    ) -> Self {
        Self {
            timestamp: Timestamp::from_instant(timestamp),
            pts,
            duration,
            data,
            is_keyframe,
        }
    }

    /// Convert timestamp back to `Instant` for comparison.
    pub fn timestamp_as_instant(&self) -> Instant {
        self.timestamp.to_instant()
    }

    /// Account for the payload capacity and the packet held by an Arc.
    /// The two reference counts are separate from the packet and the ring slot.
    pub fn shared_bytes(&self) -> usize {
        self.data.capacity() + std::mem::size_of::<Self>() + 2 * std::mem::size_of::<usize>()
    }
}

/// Policy for evicting old segments when the buffer reaches capacity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvictionPolicy {
    /// Remove the oldest segment (FIFO).
    Fifo,
    /// Remove segments older than a threshold duration.
    Age(Duration),
}

/// A snapshot of a time range extracted from the replay buffer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipExport {
    /// Start PTS of the exported clip.
    pub start_pts: i64,
    /// End PTS of the exported clip (exclusive).
    pub end_pts: i64,
    /// Number of packets in this export.
    pub packet_count: usize,
    /// Whether the first packet is a keyframe.
    pub has_keyframe_at_start: bool,
    /// Packets included in this export.
    pub packets: Vec<CompressedPacket>,
}

/// Errors specific to replay buffer operations.
#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    #[error("buffer is empty")]
    EmptyBuffer,
    #[error("invalid time range: start > end")]
    InvalidRange,
    #[error("buffer capacity exceeded: requested {requested} bytes but max is {max}")]
    CapacityExceeded { requested: usize, max: usize },
    #[error("packet data too large: {size} exceeds max packet size {limit}")]
    PacketTooLarge { size: usize, limit: usize },
    #[error("no packets found in time range")]
    NoPacketsInRange,
    #[error("invalid capacity: must be > 0")]
    InvalidCapacity,
    #[error("cannot reserve replay index storage: {0}")]
    Allocation(#[from] std::collections::TryReserveError),
}

// ─── ReplayBuffer ───────────────────────────────────────────────────────────

/// A fixed-size circular buffer for compressed video packets.
///
/// Packets are appended in capture order. When the buffer reaches capacity,
/// the oldest segment is evicted according to the configured policy.
/// Snapshots do not modify the buffer.
pub struct ReplayBuffer {
    /// The ring buffer storage.
    buffer: VecDeque<Arc<CompressedPacket>>,
    /// Maximum number of packets allowed.
    capacity: usize,
    /// Eviction policy for when capacity is reached.
    eviction_policy: EvictionPolicy,
    /// Monotonic start time (first packet appended).
    start_time: Option<Instant>,
    /// Total bytes stored (for memory budget tracking).
    total_bytes: usize,
    reserved_packet_bytes: usize,
}

impl ReplayBuffer {
    /// Create a new replay buffer with the given capacity and eviction policy.
    pub fn new(capacity: usize, eviction_policy: EvictionPolicy) -> Result<Self, ReplayError> {
        if capacity == 0 {
            return Err(ReplayError::InvalidCapacity);
        }
        Ok(Self {
            buffer: VecDeque::new(),
            capacity,
            eviction_policy,
            start_time: None,
            total_bytes: 0,
            reserved_packet_bytes: 0,
        })
    }

    /// Append a compressed packet to the buffer.
    ///
    /// If the buffer is full, the oldest segment is evicted first.
    pub fn append(&mut self, packet: CompressedPacket) -> Result<(), ReplayError> {
        if packet.data.len() > 10_000_000 {
            // 10 MB max per packet
            return Err(ReplayError::PacketTooLarge {
                size: packet.data.len(),
                limit: 10_000_000,
            });
        }

        if self.buffer.len() == self.capacity {
            if let EvictionPolicy::Age(threshold) = self.eviction_policy
                && let Some(cutoff) = self
                    .start_time
                    .and_then(|start| start.checked_add(threshold))
            {
                self.retain_since(Timestamp::from_instant(cutoff));
            }
            if self.buffer.len() == self.capacity {
                self.pop_oldest();
            }
        }

        self.start_time.get_or_insert_with(Instant::now);
        if self.buffer.len() == self.buffer.capacity() {
            // Grow geometrically, up to the configured slot limit.
            let len = self.buffer.len();
            self.buffer
                .try_reserve_exact((self.capacity - len).min(len.max(4)))?;
        }
        self.total_bytes += packet.data.len();
        self.reserved_packet_bytes += packet.shared_bytes();
        self.buffer.push_back(Arc::new(packet));
        Ok(())
    }

    fn pop_oldest(&mut self) {
        if let Some(packet) = self.buffer.pop_front() {
            self.total_bytes -= packet.data.len();
            self.reserved_packet_bytes -= packet.shared_bytes();
        }
    }

    fn retain_since(&mut self, cutoff: Timestamp) {
        self.buffer.retain(|packet| {
            if packet.timestamp < cutoff {
                self.total_bytes -= packet.data.len();
                self.reserved_packet_bytes -= packet.shared_bytes();
                return false;
            }
            true
        });
    }

    /// Drops packets before the cutoff in a buffer appended in timestamp order.
    pub fn expire_before(&mut self, cutoff: Timestamp) {
        while self.buffer.front().is_some_and(|p| p.timestamp < cutoff) {
            self.pop_oldest();
        }
        if self.buffer.is_empty() && self.buffer.capacity() > 0 {
            self.clear();
        }
    }

    /// Get a packet by index (0-based, oldest first).
    pub fn get(&self, index: usize) -> Option<&CompressedPacket> {
        self.buffer.get(index).map(Arc::as_ref)
    }

    /// Find the index of the first packet at or after the given timestamp.
    pub fn find_at_or_after(&self, target: Timestamp) -> Option<usize> {
        self.buffer.iter().position(|p| p.timestamp >= target)
    }

    /// Iterates over the packets in [start, end) without copying their data.
    pub fn packets_in(
        &self,
        start: Timestamp,
        end: Timestamp,
    ) -> Result<impl Iterator<Item = &CompressedPacket>, ReplayError> {
        Ok(self.shared_packets_in(start, end)?.map(Arc::as_ref))
    }

    /// Shares selected packets with a consumer that may outlive eviction.
    pub fn shared_packets_in(
        &self,
        start: Timestamp,
        end: Timestamp,
    ) -> Result<impl Iterator<Item = &Arc<CompressedPacket>>, ReplayError> {
        if start >= end {
            return Err(ReplayError::InvalidRange);
        }
        let index = self
            .find_at_or_after(start)
            .filter(|&i| self.buffer[i].timestamp < end)
            .ok_or(ReplayError::NoPacketsInRange)?;
        Ok(self
            .buffer
            .range(index..)
            .take_while(move |p| p.timestamp < end))
    }

    pub fn shared_packets(&self) -> impl Iterator<Item = &Arc<CompressedPacket>> {
        self.buffer.iter()
    }

    /// Export an owned snapshot covering the time range [start, end).
    pub fn snapshot(&self, start: Timestamp, end: Timestamp) -> Result<ClipExport, ReplayError> {
        let packets: Vec<_> = self.packets_in(start, end)?.cloned().collect();
        let (Some(first), Some(last)) = (packets.first(), packets.last()) else {
            return Err(ReplayError::NoPacketsInRange);
        };
        let has_keyframe = first.is_keyframe;
        let start_pts = first.pts;
        let end_pts = last
            .pts
            .saturating_add(i64::try_from(last.duration.as_nanos()).unwrap_or(i64::MAX));

        Ok(ClipExport {
            start_pts,
            end_pts,
            packet_count: packets.len(),
            has_keyframe_at_start: has_keyframe,
            packets,
        })
    }

    /// Clear the buffer (reset to empty).
    pub fn clear(&mut self) {
        self.buffer = VecDeque::new();
        self.start_time = None;
        self.total_bytes = 0;
        self.reserved_packet_bytes = 0;
    }

    /// Current number of packets in the buffer.
    pub fn len(&self) -> usize {
        self.buffer.len()
    }

    /// Whether the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    /// Total bytes stored in the buffer.
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Capacity of the ring and its packet data, excluding allocator overhead.
    pub fn allocated_bytes(&self) -> usize {
        self.buffer.capacity() * std::mem::size_of::<Arc<CompressedPacket>>()
            + self.reserved_packet_bytes
    }

    /// Bytes counted both in this ring and in a reader holding an Arc.
    pub fn shared_allocation_overlap(&self) -> usize {
        self.buffer
            .iter()
            .filter(|p| Arc::strong_count(p) > 1)
            .map(|p| p.shared_bytes())
            .sum()
    }

    /// Buffer capacity (maximum number of packets).
    pub fn capacity(&self) -> usize {
        self.capacity
    }
}

// ─── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests;
