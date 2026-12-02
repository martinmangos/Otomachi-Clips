use super::*;

/// Looks every two seconds of a pipeline that skips `skipped` slots a second.
struct Run {
    behind: Behind,
    start: Instant,
    seconds: u64,
}

impl Run {
    fn new() -> Self {
        Self {
            behind: Behind::default(),
            start: Instant::now(),
            seconds: 0,
        }
    }

    fn look(&mut self, skipped: f64) -> Option<bool> {
        self.seconds += 2;
        let age = self.seconds as f64;
        let stats = StatsSnapshot {
            frames_encoded: (age * 60.0) as u64,
            skipped_slots: (age * skipped) as u64,
            ..StatsSnapshot::default()
        };
        self.behind.step(
            self.start + Duration::from_secs(self.seconds),
            Some(stats),
            true,
        )
    }

    /// Looks until the notice changes or `limit` seconds pass.
    fn until_change(&mut self, skipped: f64, limit: u64) -> Option<(u64, bool)> {
        let from = self.seconds;
        while self.seconds - from < limit {
            if let Some(on) = self.look(skipped) {
                return Some((self.seconds - from, on));
            }
        }
        None
    }
}

#[test]
fn a_recording_that_goes_well_says_nothing() {
    let mut run = Run::new();
    assert_eq!(run.until_change(0.0, 600), None);
    // A few skipped slots are normal.
    assert_eq!(run.until_change(1.5, 600), None);
}

#[test]
fn falling_behind_for_twenty_seconds_is_said() {
    let mut run = Run::new();
    let (after, on) = run.until_change(15.0, 300).expect("a notice");
    assert!(on);
    // Ten seconds to have a rate, then twenty of it.
    assert!((28..=40).contains(&after), "{after}");
}

#[test]
fn a_short_stumble_is_not_said() {
    let mut run = Run::new();
    assert_eq!(run.until_change(15.0, 24), None);
    assert_eq!(run.until_change(0.0, 120), None);
}

#[test]
fn it_is_said_once_and_taken_back_when_it_is_well() {
    let mut run = Run::new();
    assert_eq!(run.until_change(15.0, 300).map(|(_, on)| on), Some(true));
    // Going on badly does not say it again.
    assert_eq!(run.until_change(15.0, 120), None);
    // Well again for a while.
    let (_, on) = run.until_change(0.0, 120).expect("taken back");
    assert!(!on);
}

#[test]
fn recording_off_takes_it_back_and_a_new_pipeline_is_no_rate() {
    let mut run = Run::new();
    run.until_change(15.0, 300).expect("a notice");
    let now = run.start + Duration::from_secs(run.seconds + 2);
    assert_eq!(run.behind.step(now, None, false), Some(false));
    assert_eq!(run.behind.step(now, None, false), None);
    // Counters that start again from zero are no negative rate.
    let mut fresh = Run::new();
    for _ in 0..4 {
        fresh.look(0.0);
    }
    let now = fresh.start + Duration::from_secs(fresh.seconds + 2);
    let restarted = StatsSnapshot {
        frames_encoded: 10,
        ..StatsSnapshot::default()
    };
    assert_eq!(fresh.behind.step(now, Some(restarted), true), None);
    assert!(fresh.behind.rates.is_empty());
}
