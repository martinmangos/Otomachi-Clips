use super::*;

/// One sample every five seconds for `seconds`, with `private_mb(t)`.
fn samples(seconds: u32, private_mb: impl Fn(f64) -> f64) -> Vec<Sample> {
    (1..=seconds / 5)
        .map(|i| {
            let at_s = f64::from(i * 5);
            Sample {
                at_s,
                private_mb: private_mb(at_s),
                ..Sample::default()
            }
        })
        .collect()
}

#[test]
fn a_steady_leak_shows_as_its_slope() {
    // 36 MB per hour after a one-off jump while starting.
    let run = samples(3600, |t| if t < 60.0 { 100.0 } else { 240.0 + t / 100.0 });
    let trend = trend(&run, |s| s.private_mb);
    assert!((trend.per_hour - 36.0).abs() < 1e-6, "{trend:?}");
    assert!(trend.first < 244.0 && trend.last > 272.0, "{trend:?}");
}

#[test]
fn a_flat_run_has_no_slope_and_the_start_is_left_out() {
    let run = samples(1800, |t| if t < 100.0 { 900.0 } else { 250.0 });
    let trend = trend(&run, |s| s.private_mb);
    assert!(trend.per_hour.abs() < 1e-9, "{trend:?}");
    assert!((trend.first - 250.0).abs() < 1e-9, "{trend:?}");
    // The maximum keeps the whole run.
    assert!((trend.max - 900.0).abs() < 1e-9, "{trend:?}");
}

#[test]
fn no_samples_and_one_sample_do_not_divide_by_zero() {
    assert_eq!(trend(&[], |s| s.private_mb), Trend::default());
    let one = trend(&samples(5, |_| 10.0), |s| s.private_mb);
    assert!(one.per_hour.abs() < 1e-9 && (one.last - 10.0).abs() < 1e-9);
}

#[test]
fn what_else_ran_is_taken_from_the_seconds_of_the_clip() {
    let mut run = samples(100, |_| 0.0);
    for sample in &mut run {
        // Busy only at 40 s and at 90 s.
        if sample.at_s == 40.0 || sample.at_s == 90.0 {
            sample.other_cpu_percent_of_core = 300.0;
        }
    }
    assert!((others_during(&run, 50.0, 15.0).0 - 300.0).abs() < 1e-9);
    assert!(others_during(&run, 70.0, 15.0).0.abs() < 1e-9);
}

#[test]
fn a_long_stage_or_a_silent_interval_is_a_stall() {
    let interval = |worst_ms, deliveries| Interval {
        worst_ms,
        deliveries,
        ..Interval::default()
    };
    assert!(!stalled(&interval(99.0, 60)));
    assert!(stalled(&interval(100.0, 60)));
    assert!(stalled(&interval(2.0, 0)));
}
