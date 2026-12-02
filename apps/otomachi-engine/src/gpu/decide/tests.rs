use super::*;

const REPLAY: Duration = Duration::from_secs(60);

fn program(high_performance: f64, power_saving: f64) -> Observation {
    Observation::Program(Some(Load {
        high_performance,
        power_saving,
    }))
}

fn screen(busiest_on_high_performance: f64) -> Observation {
    Observation::Screen {
        busiest_on_high_performance,
        driven_by: None,
    }
}

fn screen_driven_by(busiest_on_high_performance: f64, role: Role) -> Observation {
    Observation::Screen {
        busiest_on_high_performance,
        driven_by: Some(role),
    }
}

#[test]
fn with_no_game_a_screen_is_recorded_where_it_is_driven() {
    // The screen on the high-performance GPU, nothing drawing: stay there.
    assert_eq!(
        wanted(
            &screen_driven_by(0.0, Role::HighPerformance),
            Role::HighPerformance
        ),
        Some(Role::HighPerformance)
    );
    assert_eq!(
        wanted(
            &screen_driven_by(0.0, Role::HighPerformance),
            Role::PowerSaving
        ),
        Some(Role::HighPerformance)
    );
    // On the integrated one with no game: there.
    assert_eq!(
        wanted(
            &screen_driven_by(0.0, Role::PowerSaving),
            Role::HighPerformance
        ),
        Some(Role::PowerSaving)
    );
    // A game on the high-performance GPU wins even if the screen is elsewhere.
    assert_eq!(
        wanted(
            &screen_driven_by(30.0, Role::PowerSaving),
            Role::PowerSaving
        ),
        Some(Role::HighPerformance)
    );
}

#[test]
fn a_program_is_recorded_where_it_draws() {
    let on = Role::PowerSaving;
    // The loads measured with a game on the dedicated GPU and on the integrated.
    assert_eq!(wanted(&program(36.0, 0.0), on), Some(Role::HighPerformance));
    assert_eq!(wanted(&program(0.0, 40.0), on), Some(Role::PowerSaving));
    // Idle, minimized or loading: no reason to move.
    assert_eq!(wanted(&program(0.0, 0.0), on), None);
    assert_eq!(wanted(&program(3.0, 0.0), on), None);
    // Once there, a quiet menu keeps it.
    let there = Role::HighPerformance;
    assert_eq!(
        wanted(&program(3.0, 0.0), there),
        Some(Role::HighPerformance)
    );
    assert_eq!(wanted(&program(0.0, 0.0), there), None);
    assert_eq!(wanted(&program(0.0, 40.0), there), Some(Role::PowerSaving));
    // Closed.
    assert_eq!(
        wanted(&Observation::Program(None), there),
        Some(Role::PowerSaving)
    );
}

#[test]
fn a_screen_follows_whatever_works_the_high_performance_gpu() {
    assert_eq!(
        wanted(&screen(28.0), Role::PowerSaving),
        Some(Role::HighPerformance)
    );
    assert_eq!(
        wanted(&screen(6.0), Role::PowerSaving),
        Some(Role::PowerSaving)
    );
    assert_eq!(
        wanted(&screen(6.0), Role::HighPerformance),
        Some(Role::HighPerformance)
    );
    assert_eq!(
        wanted(&screen(1.0), Role::HighPerformance),
        Some(Role::PowerSaving)
    );
}

/// Feeds one look every two seconds from `from` to `to`; the second of the
/// first change.
fn first_change(
    switcher: &mut Switcher,
    start: Instant,
    seconds: std::ops::RangeInclusive<u64>,
    current: Role,
    wanted: Option<Role>,
    replay: Duration,
) -> Option<u64> {
    seconds.step_by(2).find(|s| {
        switcher
            .step(start + Duration::from_secs(*s), current, wanted, replay)
            .is_some()
    })
}

#[test]
fn up_in_seconds_and_back_only_after_two_minutes() {
    let start = Instant::now();
    let mut switcher = Switcher::default();
    let up = first_change(
        &mut switcher,
        start,
        0..=60,
        Role::PowerSaving,
        Some(Role::HighPerformance),
        REPLAY,
    );
    assert_eq!(up, Some(6));
    let mut switcher = Switcher::default();
    let back = first_change(
        &mut switcher,
        start,
        0..=600,
        Role::HighPerformance,
        Some(Role::PowerSaving),
        REPLAY,
    );
    assert_eq!(back, Some(120));
}

#[test]
fn a_long_memory_is_waited_out_before_going_back() {
    let mut switcher = Switcher::default();
    let back = first_change(
        &mut switcher,
        Instant::now(),
        0..=900,
        Role::HighPerformance,
        Some(Role::PowerSaving),
        Duration::from_secs(600),
    );
    assert_eq!(back, Some(630));
}

#[test]
fn evidence_that_breaks_off_starts_again() {
    let start = Instant::now();
    let at = |s| start + Duration::from_secs(s);
    let mut switcher = Switcher::default();
    let up = Some(Role::HighPerformance);
    assert_eq!(switcher.step(at(0), Role::PowerSaving, up, REPLAY), None);
    assert_eq!(switcher.step(at(4), Role::PowerSaving, up, REPLAY), None);
    assert_eq!(switcher.step(at(5), Role::PowerSaving, None, REPLAY), None);
    assert_eq!(switcher.step(at(6), Role::PowerSaving, up, REPLAY), None);
    assert_eq!(switcher.step(at(11), Role::PowerSaving, up, REPLAY), None);
    assert_eq!(switcher.step(at(12), Role::PowerSaving, up, REPLAY), up);
}

#[test]
fn a_new_source_can_go_back_at_once() {
    let start = Instant::now();
    let mut switcher = Switcher::default();
    switcher.source_changed(start);
    let back = first_change(
        &mut switcher,
        start,
        0..=600,
        Role::HighPerformance,
        Some(Role::PowerSaving),
        REPLAY,
    );
    assert_eq!(back, Some(6));
}

#[test]
fn the_users_choice_wins_over_the_evidence_unless_it_failed() {
    assert_eq!(forced(GpuPreference::Auto, false), None);
    assert_eq!(
        forced(GpuPreference::HighPerformance, false),
        Some(Role::HighPerformance)
    );
    assert_eq!(
        forced(GpuPreference::HighPerformance, true),
        Some(Role::PowerSaving)
    );
    assert_eq!(
        forced(GpuPreference::PowerSaving, false),
        Some(Role::PowerSaving)
    );
}

#[test]
fn only_missing_video_that_lasts_is_a_failure() {
    let start = Instant::now();
    let at = |s| start + Duration::from_secs(s);
    let mut health = Health::default();
    assert!(!health.failed(at(0), true, false));
    assert!(!health.failed(at(29), true, false));
    assert!(health.failed(at(30), true, false));
    // Video, or nothing to record, clears it.
    assert!(!health.failed(at(31), true, true));
    assert!(!health.failed(at(40), true, false));
    assert!(!health.failed(at(50), false, false));
    assert!(!health.failed(at(79), true, false));
}
