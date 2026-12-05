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

#[test]
fn expiry_keeps_the_cutoff_and_releases_empty_storage() {
    let mut buf = ReplayBuffer::new(600, EvictionPolicy::Fifo).unwrap();
    assert_eq!(buf.buffer.capacity(), 0);
    for timestamp in 1..=3 {
        let mut packet = make_packet(timestamp, 33, timestamp == 1);
        packet.timestamp = Timestamp::from_nanos(timestamp as u64);
        buf.append(packet).unwrap();
    }

    buf.expire_before(Timestamp::from_nanos(2));
    assert_eq!(buf.get(0).unwrap().pts, 2);
    assert_eq!(buf.total_bytes(), 200);

    buf.expire_before(Timestamp::from_nanos(4));
    assert_eq!(buf.total_bytes(), 0);
    assert_eq!(buf.buffer.capacity(), 0);
}

#[test]
fn shared_packets_keep_the_payload_once_after_eviction() {
    let mut buf = ReplayBuffer::new(1, EvictionPolicy::Fifo).unwrap();
    let packet = make_packet(10, 1, true);
    let first = packet.timestamp;
    let payload = packet.data.as_ptr();
    let allocation = packet.shared_bytes();
    buf.append(packet).unwrap();
    let saved = buf
        .shared_packets_in(first, Timestamp(u64::MAX))
        .unwrap()
        .next()
        .unwrap()
        .clone();
    assert_eq!(saved.data.as_ptr(), payload);
    assert_eq!(buf.shared_allocation_overlap(), allocation);
    buf.append(make_packet(20, 1, true)).unwrap();
    assert_eq!(buf.shared_allocation_overlap(), 0);
    assert_eq!(saved.data.as_ptr(), payload);
    assert_eq!(buf.total_bytes(), 100);
}
