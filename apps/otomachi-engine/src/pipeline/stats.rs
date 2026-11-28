//! Counters of the pipeline thread.

/// Counters updated by the pipeline thread.
#[derive(Debug, Default)]
pub struct PipelineStats {
    /// Frames delivered by the capture source.
    pub frames_captured: std::sync::atomic::AtomicU64,
    /// Frames discarded by the pacer (above target fps).
    pub frames_dropped: std::sync::atomic::AtomicU64,
    /// Frames fed to the encoder (including repeats).
    pub frames_encoded: std::sync::atomic::AtomicU64,
    /// Of `frames_encoded`, how many were repeats of the last frame (idle source).
    pub frames_repeated: std::sync::atomic::AtomicU64,
    /// Encode calls slower than two frame intervals.
    pub slow_encodes: std::sync::atomic::AtomicU64,
    /// Grid slots that got no frame at all (real stalls, not repeats).
    pub skipped_slots: std::sync::atomic::AtomicU64,
    /// Packets produced by the encoder.
    pub packets: std::sync::atomic::AtomicU64,
    /// Bytes produced by the encoder.
    pub bytes: std::sync::atomic::AtomicU64,
}

/// Plain snapshot of [`PipelineStats`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatsSnapshot {
    pub frames_captured: u64,
    pub frames_dropped: u64,
    pub frames_encoded: u64,
    pub frames_repeated: u64,
    pub slow_encodes: u64,
    pub skipped_slots: u64,
    pub packets: u64,
    pub bytes: u64,
}

impl PipelineStats {
    /// Reads all counters.
    #[must_use]
    pub fn snapshot(&self) -> StatsSnapshot {
        use std::sync::atomic::Ordering::Relaxed;
        StatsSnapshot {
            frames_captured: self.frames_captured.load(Relaxed),
            frames_dropped: self.frames_dropped.load(Relaxed),
            frames_encoded: self.frames_encoded.load(Relaxed),
            frames_repeated: self.frames_repeated.load(Relaxed),
            slow_encodes: self.slow_encodes.load(Relaxed),
            skipped_slots: self.skipped_slots.load(Relaxed),
            packets: self.packets.load(Relaxed),
            bytes: self.bytes.load(Relaxed),
        }
    }
}

/// How often the capturing pipeline logs its frame counters.
pub(super) const STATS_LOG_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// Per-second rates between two snapshots: real frames from the source,
/// repeats, pacer drops and slow encodes (evidence for performance work).
pub(super) fn stats_rates(prev: &StatsSnapshot, now: &StatsSnapshot, secs: f64) -> [f64; 6] {
    let rate = |a: u64, b: u64| (b.saturating_sub(a)) as f64 / secs.max(f64::EPSILON);
    [
        rate(prev.frames_captured, now.frames_captured),
        rate(prev.frames_encoded, now.frames_encoded),
        rate(prev.frames_repeated, now.frames_repeated),
        rate(prev.frames_dropped, now.frames_dropped),
        rate(prev.slow_encodes, now.slow_encodes),
        rate(prev.skipped_slots, now.skipped_slots),
    ]
}

#[cfg(windows)]
pub(super) fn log_stats(prev: &StatsSnapshot, now: &StatsSnapshot, elapsed: std::time::Duration) {
    let secs = elapsed.as_secs_f64();
    let [captured, encoded, repeated, dropped, slow, skipped] = stats_rates(prev, now, secs);
    let kbps = now.bytes.saturating_sub(prev.bytes) as f64 * 8.0 / 1000.0 / secs.max(f64::EPSILON);
    tracing::info!(
        captured_fps = format!("{captured:.1}"),
        encoded_fps = format!("{encoded:.1}"),
        repeated_fps = format!("{repeated:.1}"),
        dropped_fps = format!("{dropped:.1}"),
        slow_encodes_per_s = format!("{slow:.2}"),
        skipped_slots_per_s = format!("{skipped:.2}"),
        kbps = format!("{kbps:.0}"),
        "pipeline stats"
    );
}
