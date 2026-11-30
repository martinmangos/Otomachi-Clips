//! The constant-frame-rate grid: pacing, repeats and backfill (ADR-027, ADR-030).

use std::time::Duration;

/// Most holes filled before one real frame. A longer gap is a real stall: the
/// grid resyncs instead of bursting repeats into an encoder that is behind.
pub const MAX_BACKFILL: u32 = 8;

/// Whether one more hole may be filled: `typical_encode` leaves at least half a
/// frame free and this gap has not used a whole interval yet. Without it a slow
/// encoder (CPU path) falls further behind with every repeat, which opens more
/// holes (ADR-030).
#[must_use]
pub fn can_backfill(typical_encode: Duration, spent: Duration, interval: Duration) -> bool {
    typical_encode * 2 < interval && spent < interval
}

/// Running average of the encode time; one slow frame moves it by an eighth.
#[must_use]
pub fn typical_encode(previous: Duration, latest: Duration) -> Duration {
    (previous * 7 + latest) / 8
}

/// Limits a frame stream to a target rate without drift or bursts.
#[derive(Debug, Clone)]
pub struct FramePacer {
    interval_ns: i64,
    next_due_ns: Option<i64>,
    /// Grid slots passed without any frame (a resync jumped over them).
    skipped_slots: u64,
}

impl FramePacer {
    /// Creates a pacer for `fps` frames per second (0 is treated as 1).
    #[must_use]
    pub fn new(fps: u32) -> Self {
        Self {
            interval_ns: 1_000_000_000 / i64::from(fps.max(1)),
            next_due_ns: None,
            skipped_slots: 0,
        }
    }

    /// Slots the grid jumped over because no frame arrived for them.
    #[must_use]
    pub const fn skipped_slots(&self) -> u64 {
        self.skipped_slots
    }

    /// Interval between accepted frames in nanoseconds.
    #[must_use]
    pub const fn interval_ns(&self) -> i64 {
        self.interval_ns
    }

    /// Timestamp at which the next frame is due, once the first was accepted.
    #[must_use]
    pub const fn next_due_ns(&self) -> Option<i64> {
        self.next_due_ns
    }

    /// Oldest capture time [`Self::accept`] takes now: a whole interval before
    /// the next slot. `None` until the first frame.
    #[must_use]
    pub fn earliest_ns(&self) -> Option<i64> {
        self.next_due_ns.map(|due| due - self.interval_ns)
    }

    /// The next slot, when a real frame captured at `pts_ns` would jump over it.
    /// The caller fills it with the previous frame ([`Self::accept`] at the
    /// slot's own time) before offering the new one.
    ///
    /// The wall-clock repeat alone cannot do this: WGC stamps frames with the
    /// vblank that will show them, so they arrive before their own timestamp and
    /// beat the repeat deadline (ADR-030).
    #[must_use]
    pub fn hole_before(&self, pts_ns: i64) -> Option<i64> {
        // Same bound as the resync in `accept`.
        self.next_due_ns
            .filter(|due| pts_ns >= due + self.interval_ns + self.interval_ns / 2)
    }

    /// Returns true if a frame with timestamp `pts_ns` should be encoded; it
    /// then fills the next slot.
    ///
    /// A frame may be up to a whole interval early. Capture stamps land on
    /// display refreshes, so a source at the target rate arrives a refresh or
    /// two off its slot. With half an interval of tolerance those frames were
    /// dropped and a later slot repeated the previous picture (ADR-035). A
    /// faster source is still limited: each accepted frame moves the grid.
    pub fn accept(&mut self, pts_ns: i64) -> bool {
        let Some(due) = self.next_due_ns else {
            self.next_due_ns = Some(pts_ns + self.interval_ns);
            return true;
        };
        if self.earliest_ns().is_some_and(|earliest| pts_ns < earliest) {
            return false;
        }
        let next = due + self.interval_ns;
        // If we fell more than one and a half intervals behind, resync instead of
        // bursting. A frame up to half an interval past `next` (delivery latency
        // under WGC jitter) still fills this slot rather than skipping one.
        self.next_due_ns = Some(if pts_ns >= next + self.interval_ns / 2 {
            self.skipped_slots += ((pts_ns - due) / self.interval_ns) as u64;
            pts_ns + self.interval_ns
        } else {
            next
        });
        true
    }
}

/// Snaps real capture times onto a constant-frame-rate grid.
///
/// Every encoded frame gets `pts = slot * 1e9 / fps` (ns) where `slot` is the
/// nearest grid position to its real timestamp, forced to be strictly greater
/// than the previous slot. The stream is therefore CFR: constant 1/fps deltas,
/// with a gap of whole frames only after a real stall. Capture jitter never
/// reaches the encoder or the MP4 `stts` (see ARCHITECTURE.md, "Timestamps").
#[derive(Debug, Clone)]
pub struct CfrClock {
    fps: u32,
    last_slot: Option<i64>,
}

impl CfrClock {
    /// Creates a clock for `fps` frames per second (0 is treated as 1).
    #[must_use]
    pub fn new(fps: u32) -> Self {
        Self {
            fps: fps.max(1),
            last_slot: None,
        }
    }

    /// Exact (rounded) time of grid slot `slot`, in nanoseconds.
    #[must_use]
    pub fn slot_ns(&self, slot: i64) -> i64 {
        let num = i128::from(slot) * 1_000_000_000;
        let fps = i128::from(self.fps);
        i64::try_from((num + fps / 2) / fps).unwrap_or(i64::MAX)
    }

    /// Assigns the next grid timestamp to a frame captured at `raw_ns`.
    /// Returns `(pts_ns, duration_ns)`; the duration is one frame interval.
    pub fn assign(&mut self, raw_ns: i64) -> (i64, i64) {
        let fps = i128::from(self.fps);
        let nearest = (i128::from(raw_ns.max(0)) * fps + 500_000_000) / 1_000_000_000;
        let nearest = i64::try_from(nearest).unwrap_or(i64::MAX);
        let slot = self.last_slot.map_or(nearest, |l| nearest.max(l + 1));
        let duration = self.slot_ns(slot + 1) - self.slot_ns(slot);
        self.last_slot = Some(slot);
        (self.slot_ns(slot), duration)
    }
}

/// Longest the thread waits for a fresh frame before repeating the last one.
#[must_use]
pub fn repeat_timeout(fps: u32) -> Duration {
    let interval = Duration::from_nanos(1_000_000_000 / u64::from(fps.max(1)));
    (interval * 3 / 2).max(Duration::from_millis(5))
}

/// Shortest wait before a repeat. With the GPU saturated, Windows handed
/// frames over 20 to 28 ms after capturing them; a repeat that came first made
/// the frame look too old, and it was lost (ADR-047).
const LATE_DELIVERY_NS: i64 = 33_333_333;

/// How long past a slot's due time the thread waits for a real frame before
/// repeating the last one: [`LATE_DELIVERY_NS`], a whole interval, or 1.5
/// display refresh periods (WGC delivers on vblanks, with jitter of about
/// one, ADR-027), whichever is longest. Waiting costs a replay nothing; after
/// half an interval, a repeat took the slot of frames that came late, mostly
/// with sources near 75 fps (ADR-036).
#[must_use]
pub fn repeat_slack_ns(interval_ns: i64, refresh_hz: f64) -> i64 {
    let refresh_ns = (1e9 / refresh_hz.max(1.0)) as i64;
    interval_ns.max(refresh_ns * 3 / 2).max(LATE_DELIVERY_NS)
}

#[cfg(test)]
mod tests;
