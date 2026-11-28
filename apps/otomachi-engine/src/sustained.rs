//! Does the encoder keep up with the target frame rate? (ADR-031 §7)
//!
//! A registered "hardware" MFT may still be far from real time (the AV1 MFT of
//! an Intel UHD reached 17 of 60 fps). The pipeline cannot know that in
//! advance, so it watches what actually gets encoded.

use std::time::{Duration, Instant};

/// Length of one measurement.
const WINDOW: Duration = Duration::from_secs(5);
/// Share of the target below which a window counts as behind.
const MINIMUM: f64 = 0.9;
/// Consecutive windows behind before reporting: start-ups and one-off stalls
/// are not a verdict.
const STRIKES: u32 = 2;

/// Reports once when the encoded rate stays below the target.
#[derive(Debug)]
pub struct SustainedRate {
    target_fps: u32,
    start: Option<(Instant, u64)>,
    strikes: u32,
    reported: bool,
}

impl SustainedRate {
    #[must_use]
    pub const fn new(target_fps: u32) -> Self {
        Self {
            target_fps,
            start: None,
            strikes: 0,
            reported: false,
        }
    }

    /// Forgets the running measurement (after a pause or a new encoder). What
    /// was already reported stays reported.
    pub fn restart(&mut self) {
        self.start = None;
        self.strikes = 0;
    }

    /// Feeds the total of encoded frames. Returns the measured rate the first
    /// time the encoder has been behind for long enough.
    pub fn observe(&mut self, now: Instant, encoded: u64) -> Option<f64> {
        let Some((since, base)) = self.start else {
            self.start = Some((now, encoded));
            return None;
        };
        let elapsed = now.saturating_duration_since(since);
        if elapsed < WINDOW {
            return None;
        }
        self.start = Some((now, encoded));
        let rate = encoded.saturating_sub(base) as f64 / elapsed.as_secs_f64();
        if rate >= f64::from(self.target_fps) * MINIMUM {
            self.strikes = 0;
            return None;
        }
        self.strikes += 1;
        if self.strikes < STRIKES || self.reported {
            return None;
        }
        self.reported = true;
        Some(rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds one observation per second at `fps`, returning what was reported.
    fn run(watch: &mut SustainedRate, from: u64, seconds: u64, fps: u64) -> Vec<f64> {
        let origin = Instant::now();
        (from..from + seconds)
            .filter_map(|s| watch.observe(origin + Duration::from_secs(s), s * fps))
            .collect()
    }

    #[test]
    fn a_keeping_up_encoder_is_never_reported() {
        assert!(run(&mut SustainedRate::new(60), 0, 120, 60).is_empty());
        // 55 of 60 is within the margin.
        assert!(run(&mut SustainedRate::new(60), 0, 120, 55).is_empty());
    }

    #[test]
    fn a_slow_encoder_is_reported_once_after_two_windows() {
        let reports = run(&mut SustainedRate::new(60), 0, 60, 17);
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert!((reports[0] - 17.0).abs() < 1.0);
        // One slow window alone is not enough.
        assert!(run(&mut SustainedRate::new(60), 0, 9, 17).is_empty());
    }

    #[test]
    fn restarting_forgets_the_strikes() {
        let mut watch = SustainedRate::new(60);
        assert!(run(&mut watch, 0, 6, 10).is_empty());
        watch.restart();
        assert!(run(&mut watch, 10, 6, 10).is_empty());
    }
}
