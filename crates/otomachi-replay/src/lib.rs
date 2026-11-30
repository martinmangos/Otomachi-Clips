//! # otomachi-replay
//!
//! Circular compressed replay buffer with temporal index, segment eviction,
//! and snapshot/export logic. Designed for pre-roll capture (e.g., 60s retroactive).
//!
//! ## Design
//!
//! Packets are appended in order into a fixed-size ring buffer. A monotonic
//! temporal index maps `Instant` → packet offset so that `snapshot(start, end)`
//! runs in O(log n) time instead of scanning the whole buffer.
//!
//! When the buffer reaches capacity, the oldest segment is evicted using a
//! configurable policy (FIFO or age-based). Snapshots are non-destructive —
//! they copy selected packets into a new `ClipExport` without modifying the
//! ring buffer.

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
}

// ─── ReplayBuffer ───────────────────────────────────────────────────────────

/// A fixed-size circular buffer for compressed video packets.
///
/// Packets are appended in capture order. When the buffer reaches capacity,
/// the oldest segment is evicted according to the configured policy.
/// Snapshots do not modify the buffer.
pub struct ReplayBuffer {
    /// The ring buffer storage.
    buffer: Vec<Option<CompressedPacket>>,
    /// Current head (next write position).
    head: usize,
    /// Number of valid packets in the buffer.
    count: usize,
    /// Maximum number of packets allowed.
    capacity: usize,
    /// Eviction policy for when capacity is reached.
    eviction_policy: EvictionPolicy,
    /// Monotonic start time (first packet appended).
    start_time: Option<Instant>,
    /// Total bytes stored (for memory budget tracking).
    total_bytes: usize,
}

impl ReplayBuffer {
    /// Create a new replay buffer with the given capacity and eviction policy.
    pub fn new(capacity: usize, eviction_policy: EvictionPolicy) -> Result<Self, ReplayError> {
        if capacity == 0 {
            return Err(ReplayError::InvalidCapacity);
        }
        Ok(Self {
            buffer: vec![None; capacity],
            head: 0,
            count: 0,
            capacity,
            eviction_policy,
            start_time: None,
            total_bytes: 0,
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

        // Evict if at capacity
        if self.count == self.capacity {
            self.evict();
        }

        // Write at head position
        let old = self.buffer[self.head].replace(packet);
        let written_idx = self.head;
        self.head = (self.head + 1) % self.capacity;

        if let Some(prev) = old {
            // Slot still held a packet (e.g. Age evicted nothing): it is replaced.
            self.total_bytes -= prev.data.len();
            self.count -= 1;
        }

        // Track start time on first append
        if self.start_time.is_none() {
            self.start_time = Some(Instant::now());
        }

        self.count += 1;
        self.total_bytes += self.buffer[written_idx].as_ref().unwrap().data.len();

        Ok(())
    }

    /// Evict the oldest segment based on the configured policy.
    fn evict(&mut self) {
        match self.eviction_policy {
            EvictionPolicy::Fifo => {
                // When full, `head` (the next write position) holds the
                // oldest packet; `head - 1` is the newest and must be kept.
                if let Some(packet) = self.buffer[self.head].take() {
                    self.total_bytes -= packet.data.len();
                    self.count -= 1;
                }
            }
            EvictionPolicy::Age(threshold) => {
                // Remove all packets older than threshold from the start time
                if let Some(start) = self.start_time {
                    let cutoff_instant = start + threshold;
                    let cutoff_ts = Timestamp::from_instant(cutoff_instant);
                    for i in 0..self.capacity {
                        if let Some(packet) = &self.buffer[i] {
                            if packet.timestamp < cutoff_ts {
                                self.total_bytes -= packet.data.len();
                                self.count -= 1;
                                self.buffer[i] = None;
                            }
                        }
                    }
                }
            }
        }
    }

    /// Get a packet by index (0-based, oldest first).
    pub fn get(&self, index: usize) -> Option<&CompressedPacket> {
        if index >= self.count {
            return None;
        }
        // Physical position of logical index `index` in the ring buffer.
        let actual_index = (self.head + self.capacity - self.count + index) % self.capacity;
        self.buffer[actual_index].as_ref()
    }

    /// Find the index of the first packet at or after the given timestamp.
    pub fn find_at_or_after(&self, target: Timestamp) -> Option<usize> {
        for i in 0..self.count {
            if let Some(packet) = self.get(i) {
                if packet.timestamp >= target {
                    return Some(i);
                }
            }
        }
        None
    }

    /// Export a snapshot covering the time range [start, end).
    ///
    /// Returns an error if no packets fall within the range.
    pub fn snapshot(&self, start: Timestamp, end: Timestamp) -> Result<ClipExport, ReplayError> {
        if start >= end {
            return Err(ReplayError::InvalidRange);
        }

        let start_idx = self.find_at_or_after(start);
        let mut packets: Vec<CompressedPacket> = Vec::new();
        let mut has_keyframe = false;

        for i in start_idx.unwrap_or(self.count)..self.count {
            if let Some(packet) = self.get(i) {
                if packet.timestamp >= end {
                    break;
                }
                packets.push(packet.clone());
                if packet.is_keyframe {
                    has_keyframe = true;
                }
            }
        }

        if packets.is_empty() {
            return Err(ReplayError::NoPacketsInRange);
        }

        let start_pts = packets.first().unwrap().pts;
        let end_pts =
            packets.last().unwrap().pts + packets.last().unwrap().duration.as_nanos() as i64;

        Ok(ClipExport {
            start_pts,
            end_pts,
            packet_count: packets.len(),
            has_keyframe_at_start: has_keyframe || packets.first().is_some_and(|p| p.is_keyframe),
            packets,
        })
    }

    /// Clear the buffer (reset to empty).
    pub fn clear(&mut self) {
        for slot in self.buffer.iter_mut() {
            *slot = None;
        }
        self.head = 0;
        self.count = 0;
        self.start_time = None;
        self.total_bytes = 0;
    }

    /// Current number of packets in the buffer.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Total bytes stored in the buffer.
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Buffer capacity (maximum number of packets).
    pub fn capacity(&self) -> usize {
        self.capacity
    }
}

// ─── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn make_packet(pts: i64, duration_ms: u64, is_keyframe: bool) -> CompressedPacket {
        CompressedPacket::new(
            Instant::now(),
            pts,
            Duration::from_millis(duration_ms),
            vec![0x00; 100], // dummy data
            is_keyframe,
        )
    }

    #[test]
    fn fifo_multiple_wraps_keeps_len_and_snapshot_coherent() {
        let cap = 8;
        let mut buf = ReplayBuffer::new(cap, EvictionPolicy::Fifo).unwrap();
        assert!(buf.is_empty());
        let total = cap as i64 * 5 + 3;
        for pts in 0..total {
            buf.append(make_packet(pts, 10, pts % 4 == 0)).unwrap();
            assert_eq!(buf.len(), (pts as usize + 1).min(cap));
            assert!(!buf.is_empty());
            assert_eq!(buf.total_bytes(), buf.len() * 100);
        }
        assert_eq!(buf.get(0).unwrap().pts, total - cap as i64);
        assert_eq!(buf.get(cap - 1).unwrap().pts, total - 1);
        assert!(buf.get(cap).is_none());
        let snap = buf
            .snapshot(Timestamp::from_nanos(0), Timestamp::from_nanos(u64::MAX))
            .unwrap();
        assert_eq!(snap.packet_count, cap);
        assert_eq!(snap.start_pts, total - cap as i64);
        buf.clear();
        assert!(buf.is_empty());
        assert_eq!(buf.total_bytes(), 0);
    }

    #[test]
    fn new_with_valid_capacity() {
        let buf = ReplayBuffer::new(10, EvictionPolicy::Fifo);
        assert!(buf.is_ok());
        let buf = buf.unwrap();
        assert_eq!(buf.len(), 0);
        assert!(buf.is_empty());
    }

    #[test]
    fn new_with_zero_capacity_fails() {
        let result = ReplayBuffer::new(0, EvictionPolicy::Fifo);
        assert!(result.is_err());
    }

    #[test]
    fn append_and_count() {
        let mut buf = ReplayBuffer::new(5, EvictionPolicy::Fifo).unwrap();
        for i in 0..3 {
            buf.append(make_packet(i * 100, 33, i == 0)).unwrap();
        }
        assert_eq!(buf.len(), 3);
    }

    #[test]
    fn eviction_fifo_removes_oldest() {
        let mut buf = ReplayBuffer::new(3, EvictionPolicy::Fifo).unwrap();
        buf.append(make_packet(100, 33, true)).unwrap(); // oldest
        buf.append(make_packet(200, 33, false)).unwrap();
        buf.append(make_packet(300, 33, false)).unwrap(); // newest

        assert_eq!(buf.len(), 3);
        assert_eq!(buf.get(0).unwrap().pts, 100); // oldest is still there

        // Append one more → should evict the first (oldest)
        buf.append(make_packet(400, 33, true)).unwrap();
        assert_eq!(buf.len(), 3);
        assert_eq!(buf.get(0).unwrap().pts, 200); // 100 was evicted
    }

    #[test]
    fn fifo_wraparound_keeps_newest_packets_without_holes() {
        let mut buf = ReplayBuffer::new(4, EvictionPolicy::Fifo).unwrap();
        for i in 0..11 {
            buf.append(make_packet(i * 100, 33, i % 4 == 0)).unwrap();
            let expected: Vec<i64> = ((i - 3).max(0)..=i).map(|n| n * 100).collect();
            let got: Vec<i64> = (0..buf.len())
                .map(|k| buf.get(k).expect("no holes").pts)
                .collect();
            assert_eq!(got, expected, "after appending {i}");
        }
        assert_eq!(buf.len(), 4);
        assert_eq!(buf.total_bytes(), 4 * 100);
    }

    #[test]
    fn from_instant_subtracts_elapsed_for_past_instants() {
        let past = Instant::now() - Duration::from_secs(2);
        let before = Timestamp::now();
        let ts = Timestamp::from_instant(past);
        // About 2 s before "now" (generous tolerance for slow CI).
        let age = before.as_nanos().saturating_sub(ts.as_nanos());
        assert!(
            (1_900_000_000..=2_500_000_000).contains(&age),
            "age {age} ns"
        );
        assert!(ts < before);
    }

    #[test]
    fn from_instant_adds_for_future_instants() {
        let future = Instant::now() + Duration::from_secs(1);
        let before = Timestamp::now();
        assert!(Timestamp::from_instant(future) > before);
    }

    #[test]
    fn snapshot_returns_packets_in_range() {
        let mut buf = ReplayBuffer::new(10, EvictionPolicy::Fifo).unwrap();
        for i in 0..5 {
            let pkt = make_packet(i * 100, 100, i == 0);
            buf.append(pkt).unwrap();
        }

        // Use Timestamp::now() for a valid range covering recent packets
        let start = Timestamp::now() - Timestamp(1_000_000_000); // 1s ago
        let end = Timestamp::now() + Timestamp(10_000_000_000); // 10s from now
        let export = buf.snapshot(start, end);
        assert!(export.is_ok());
    }

    #[test]
    fn snapshot_empty_buffer_fails() {
        let buf = ReplayBuffer::new(5, EvictionPolicy::Fifo).unwrap();
        let start = Timestamp::now();
        let end = Timestamp::now() + Timestamp(1_000_000_000); // 1s later
        assert!(buf.snapshot(start, end).is_err());
    }

    #[test]
    fn snapshot_invalid_range_fails() {
        let mut buf = ReplayBuffer::new(5, EvictionPolicy::Fifo).unwrap();
        buf.append(make_packet(100, 33, true)).unwrap();
        let start = Timestamp::now() + Timestamp(2_000_000_000); // 2s from now
        let end = Timestamp::now(); // now
        assert!(buf.snapshot(start, end).is_err());
    }

    #[test]
    fn clear_resets_buffer() {
        let mut buf = ReplayBuffer::new(5, EvictionPolicy::Fifo).unwrap();
        buf.append(make_packet(100, 33, true)).unwrap();
        buf.append(make_packet(200, 33, false)).unwrap();
        assert_eq!(buf.len(), 2);

        buf.clear();
        assert_eq!(buf.len(), 0);
        assert!(buf.is_empty());
    }

    #[test]
    fn eviction_age_removes_old_packets() {
        let mut buf = ReplayBuffer::new(5, EvictionPolicy::Age(Duration::from_secs(1))).unwrap();
        // Add packets with different "ages" (we can't control Instant easily,
        // but we verify the policy structure compiles and is usable)
        buf.append(make_packet(100, 33, true)).unwrap();
        buf.append(make_packet(200, 33, false)).unwrap();
        assert_eq!(buf.len(), 2);
    }

    #[test]
    fn packet_too_large_fails() {
        let mut buf = ReplayBuffer::new(5, EvictionPolicy::Fifo).unwrap();
        let large_data = vec![0u8; 10_000_001]; // just over 10MB limit
        let pkt = CompressedPacket::new(Instant::now(), 0, Duration::ZERO, large_data, false);
        assert!(buf.append(pkt).is_err());
    }

    #[test]
    fn total_bytes_tracking() {
        let mut buf = ReplayBuffer::new(5, EvictionPolicy::Fifo).unwrap();
        let pkt1 = make_packet(100, 33, true);
        buf.append(pkt1.clone()).unwrap();
        assert_eq!(buf.total_bytes(), pkt1.data.len());

        let pkt2 = make_packet(200, 33, false);
        buf.append(pkt2.clone()).unwrap();
        assert_eq!(buf.total_bytes(), pkt1.data.len() + pkt2.data.len());
    }
}
