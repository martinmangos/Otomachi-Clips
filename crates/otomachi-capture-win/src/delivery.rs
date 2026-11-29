//! Which captured frames are wanted, and how often Windows is asked for them
//! (ADR-035).
//!
//! A source near the target rate needs every composition: two of its frames can
//! be one refresh apart, and a longer `MinUpdateInterval` skips the second.
//! A much faster source has frames to spare, and every composition delivered
//! costs GPU time that the game loses.
//!
//! A capture with a target rate starts spaced. Measured: when it started with
//! every composition, spacing it later cut the deliveries but the game did not
//! get its GPU time back.

use std::time::{Duration, Instant};

use windows::Graphics::Capture::Direct3D11CaptureFrame;

/// A delivery that changed less than one part in this many of the picture
/// shows the same picture. Measured at 2560x1440 (ADR-036): the cursor changes
/// under 0.1 % and animations of other windows up to 2.6 %; a new frame of the
/// recorded window changes all of its area.
const SMALL_PART: u64 = 20;

const fn is_small(changed: u64, picture: u64) -> bool {
    changed.saturating_mul(SMALL_PART) < picture
}

/// Whether Windows says `frame` changed only a small part of the picture.
/// `false` where it cannot tell.
pub(crate) fn changes_almost_nothing(frame: &Direct3D11CaptureFrame) -> bool {
    let read = || -> windows::core::Result<bool> {
        let size = frame.ContentSize()?;
        let picture = u64::from(size.Width.unsigned_abs()) * u64::from(size.Height.unsigned_abs());
        let regions = frame.DirtyRegions()?;
        let mut changed = 0u64;
        for index in 0..regions.Size()? {
            let area = regions.GetAt(index)?;
            changed += u64::from(area.Width.unsigned_abs()) * u64::from(area.Height.unsigned_abs());
        }
        Ok(is_small(changed, picture))
    };
    read().unwrap_or(false)
}

/// Every composition: 1 ms, in 100 ns ticks.
const EVERY_COMPOSITION: i64 = 10_000;
/// How long deliveries are counted before deciding, in 100 ns ticks.
const WINDOW: i64 = 10_000_000;

/// The `MinUpdateInterval` of one capture, from what it delivers.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Delivery {
    /// Half a frame of the target rate; asked for while the source is fast.
    spaced: i64,
    interval: i64,
    since: Option<i64>,
    delivered: u32,
    wanted: u32,
    /// Every delivery since the capture was created.
    total: u64,
    /// The interval no longer follows the deliveries (benchmarks only).
    frozen: bool,
}

impl Delivery {
    /// Every composition, whatever arrives: for a capture with no target rate.
    pub(crate) const UNPACED: Self = Self {
        spaced: EVERY_COMPOSITION,
        interval: EVERY_COMPOSITION,
        since: None,
        delivered: 0,
        wanted: 0,
        total: 0,
        frozen: false,
    };

    pub(crate) fn for_fps(fps: u32) -> Self {
        let half_frame = 10_000_000 / (2 * i64::from(fps.max(1)));
        Self::starting_at(half_frame.max(EVERY_COMPOSITION))
    }

    const fn starting_at(spaced: i64) -> Self {
        Self {
            spaced,
            interval: spaced,
            ..Self::UNPACED
        }
    }

    /// The interval to ask for now, in 100 ns ticks.
    pub(crate) const fn interval(&self) -> i64 {
        self.interval
    }

    /// Forgets the count: a new capture starts as the first one did.
    pub(crate) fn restart(&mut self) {
        *self = Self {
            total: self.total,
            ..Self::starting_at(self.spaced)
        };
    }

    /// Holds `interval` whatever arrives.
    pub(crate) fn freeze(&mut self, interval: i64) {
        (self.interval, self.frozen) = (interval, true);
    }

    pub(crate) const fn total(&self) -> u64 {
        self.total
    }

    /// Counts a delivered frame stamped `stamp`, `wanted` or surplus. Returns
    /// the new interval when it has to change.
    pub(crate) fn observe(&mut self, stamp: i64, wanted: bool) -> Option<i64> {
        self.total += 1;
        if self.frozen {
            return None;
        }
        let since = *self.since.get_or_insert(stamp);
        self.delivered += 1;
        self.wanted += u32::from(wanted);
        if stamp.saturating_sub(since) < WINDOW {
            return None;
        }
        let (delivered, wanted) = (u64::from(self.delivered), u64::from(self.wanted));
        let next = if delivered * 4 >= wanted * 7 {
            // 1.75 deliveries or more per frame used: the source is fast.
            self.spaced
        } else if delivered * 100 <= wanted * 115 {
            // Hardly any surplus: every composition costs nothing extra.
            EVERY_COMPOSITION
        } else {
            self.interval
        };
        (self.since, self.delivered, self.wanted) = (Some(stamp), 0, 0);
        (next != self.interval).then(|| {
            tracing::debug!(delivered, wanted, ticks = next, "capture interval changed");
            self.interval = next;
            next
        })
    }
}

/// When the frame stamped `stamp` (100 ns ticks) was captured, from the
/// arrival instant and the stamp of the first frame.
pub(crate) fn instant_of((first_instant, first_stamp): (Instant, i64), stamp: i64) -> Instant {
    let ticks = u64::try_from(stamp - first_stamp).unwrap_or(0);
    first_instant + Duration::from_nanos(ticks * 100)
}

/// Whether a frame is older than `limit`; never before the first frame.
pub(crate) fn captured_before(
    anchor: Option<(Instant, i64)>,
    stamp: i64,
    limit: Option<Instant>,
) -> bool {
    anchor
        .zip(limit)
        .is_some_and(|(anchor, limit)| instant_of(anchor, stamp) < limit)
}

#[cfg(test)]
mod size_tests {
    use super::is_small;

    #[test]
    fn the_cursor_and_other_windows_are_small_changes_a_new_frame_is_not() {
        // Measured areas on a 2560x1440 screen, and a 1280x720 window.
        let screen = 2560 * 1440;
        assert!(is_small(1_188, screen));
        assert!(is_small(95_491, screen));
        assert!(!is_small(1280 * 720, screen));
        assert!(!is_small(screen, screen));
        assert!(is_small(1_188, 1280 * 720));
        // Nothing reported as changed is no new picture either.
        assert!(is_small(0, screen));
    }
}
