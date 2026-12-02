use super::*;

const POWER: Role = Role::PowerSaving;
const HIGH: Role = Role::HighPerformance;

/// A pipeline's counters for `seconds` of recording that skips `skipped` slots
/// a second at 60 fps.
fn counters(seconds: f64, skipped: f64) -> StatsSnapshot {
    StatsSnapshot {
        frames_encoded: (seconds * 60.0) as u64,
        skipped_slots: (seconds * skipped) as u64,
        ..StatsSnapshot::default()
    }
}

/// Looks every two seconds, in a pipeline that has run `age` seconds when the
/// look is taken, skipping `skipped` a second.
struct Run {
    placement: Placement,
    start: Instant,
    seconds: u64,
    started_at: u64,
}

impl Run {
    fn new() -> Self {
        Self {
            placement: Placement::default(),
            start: Instant::now(),
            seconds: 0,
            started_at: 0,
        }
    }

    /// A look two seconds later.
    fn look(&mut self, current: Role, skipped: f64, other: Option<Role>) -> Option<Move> {
        self.seconds += 2;
        let age = (self.seconds - self.started_at) as f64;
        let now = self.start + Duration::from_secs(self.seconds);
        self.placement
            .step(now, current, Some(counters(age, skipped)), true, other)
    }

    /// The pipeline starts again: its counters begin at zero.
    fn restarted(&mut self) {
        self.started_at = self.seconds;
    }

    /// Looks until a move or `limit` seconds pass.
    fn until_move(
        &mut self,
        current: Role,
        skipped: f64,
        other: Option<Role>,
        limit: u64,
    ) -> Option<(u64, Move)> {
        let from = self.seconds;
        while self.seconds - from < limit {
            if let Some(found) = self.look(current, skipped, other) {
                return Some((self.seconds - from, found));
            }
        }
        None
    }
}

#[test]
fn a_recording_that_goes_well_never_moves() {
    let mut run = Run::new();
    assert_eq!(run.until_move(HIGH, 0.0, Some(POWER), 600), None);
    // Some skipped slots are normal.
    assert_eq!(run.until_move(HIGH, 1.0, Some(POWER), 600), None);
}

#[test]
fn the_other_gpu_is_tried_after_fifteen_seconds_of_going_badly() {
    let mut run = Run::new();
    let (after, found) = run
        .until_move(HIGH, 15.0, Some(POWER), 300)
        .expect("a trial");
    assert_eq!(found, Move::Try(POWER));
    // Ten seconds to have a rate, then fifteen of it.
    assert!((20..=34).contains(&after), "{after}");
}

#[test]
fn nothing_is_tried_when_there_is_no_other_gpu_to_reach() {
    let mut run = Run::new();
    assert_eq!(run.until_move(HIGH, 15.0, None, 600), None);
    // Nor the one it is on.
    assert_eq!(run.until_move(HIGH, 15.0, Some(HIGH), 600), None);
}

#[test]
fn a_gpu_that_does_much_better_is_kept() {
    let mut run = Run::new();
    run.until_move(HIGH, 15.0, Some(POWER), 300)
        .expect("a trial");
    run.restarted();
    // On the other GPU it skips almost nothing: no move for as long as it goes.
    assert_eq!(run.until_move(POWER, 0.2, Some(HIGH), 600), None);
}

#[test]
fn a_gpu_that_won_is_pinned_for_ten_minutes_and_a_new_source_unpins_it() {
    let mut run = Run::new();
    run.until_move(HIGH, 15.0, Some(POWER), 300)
        .expect("a trial");
    run.restarted();
    run.until_move(POWER, 0.2, Some(HIGH), 60);
    let at = |s: u64| run.start + Duration::from_secs(s);
    assert!(run.placement.pinned(at(run.seconds)));
    assert!(!run.placement.pinned(at(run.seconds + 11 * 60)));
    run.placement.new_source();
    assert!(!run.placement.pinned(at(run.seconds)));
}

#[test]
fn a_gpu_that_did_not_help_is_known_as_rejected() {
    let mut run = Run::new();
    run.until_move(HIGH, 15.0, Some(POWER), 300)
        .expect("a trial");
    run.restarted();
    run.until_move(POWER, 14.0, Some(HIGH), 300)
        .expect("a revert");
    let now = run.start + Duration::from_secs(run.seconds);
    assert!(run.placement.rejects(now, POWER));
    assert!(!run.placement.rejects(now, HIGH));
    assert!(
        !run.placement
            .rejects(now + REJECT_FOR + Duration::from_secs(1), POWER)
    );
}

#[test]
fn a_gpu_that_does_not_help_is_left_and_not_tried_again_for_a_while() {
    let mut run = Run::new();
    run.until_move(HIGH, 15.0, Some(POWER), 300)
        .expect("a trial");
    run.restarted();
    let (_, back) = run
        .until_move(POWER, 14.0, Some(HIGH), 300)
        .expect("a revert");
    assert_eq!(back, Move::Revert(HIGH));
    run.restarted();
    // Still going badly on the first GPU: the other is ruled out for half an hour.
    assert_eq!(run.until_move(HIGH, 15.0, Some(POWER), 25 * 60), None);
    // And tried again after.
    let (_, again) = run
        .until_move(HIGH, 15.0, Some(POWER), 10 * 60)
        .expect("a second trial");
    assert_eq!(again, Move::Try(POWER));
}

#[test]
fn a_trial_with_no_counters_is_given_up() {
    let mut placement = Placement::default();
    let start = Instant::now();
    let mut seconds = 0;
    let mut tried = false;
    while seconds < 600 && !tried {
        seconds += 2;
        let now = start + Duration::from_secs(seconds);
        tried = placement.step(
            now,
            HIGH,
            Some(counters(seconds as f64, 15.0)),
            true,
            Some(POWER),
        ) == Some(Move::Try(POWER));
    }
    assert!(tried);
    // The pipeline never gives counters again (it cannot start).
    let mut reverted = None;
    for _ in 0..60 {
        seconds += 2;
        let now = start + Duration::from_secs(seconds);
        if let Some(found) = placement.step(now, POWER, None, true, Some(HIGH)) {
            reverted = Some(found);
            break;
        }
    }
    assert_eq!(reverted, Some(Move::Revert(HIGH)));
}

#[test]
fn counters_that_start_again_are_not_a_rate() {
    let mut placement = Placement::default();
    let start = Instant::now();
    let at = |s| start + Duration::from_secs(s);
    let moved = |placement: &mut Placement, s, stats| {
        placement.step(at(s), HIGH, Some(stats), true, Some(POWER))
    };
    for step in 1..=3 {
        assert_eq!(
            moved(&mut placement, step * 2, counters((step * 2) as f64, 0.0)),
            None
        );
    }
    // A pipeline restart: less than before, which is no negative rate.
    assert_eq!(moved(&mut placement, 8, counters(2.0, 0.0)), None);
    assert!(placement.rates.is_empty());
}

#[test]
fn recording_off_forgets_everything() {
    let mut run = Run::new();
    run.until_move(HIGH, 15.0, Some(POWER), 300)
        .expect("a trial");
    let now = run.start + Duration::from_secs(run.seconds + 2);
    assert_eq!(
        run.placement.step(now, POWER, None, false, Some(HIGH)),
        None
    );
    assert!(matches!(run.placement.state, State::Steady));
}
