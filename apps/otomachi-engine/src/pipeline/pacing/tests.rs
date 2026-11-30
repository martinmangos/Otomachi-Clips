use std::time::Duration;

use super::*;

/// Source frames at `k * interval + jitter(k)`; each frame is offered to a
/// pacer the way the pipeline does (accepted unless dropped). Returns drops.
fn drops_with_jitter(fps: u32, source_div: i64, jitter: impl Fn(i64) -> i64) -> usize {
    let mut p = FramePacer::new(fps);
    let step = p.interval_ns() * source_div;
    (0..200)
        .filter(|k| !p.accept(1_000_000_000 + k * step + jitter(*k)))
        .count()
}

#[test]
fn pacer_steady_slow_source_never_drops() {
    // Source at half the target rate.
    assert_eq!(drops_with_jitter(60, 2, |_| 0), 0);
}

#[test]
fn pacer_tolerates_jitter_of_a_third_of_the_interval() {
    let third = FramePacer::new(60).interval_ns() / 3;
    // Source at the target rate; alternating early/late frames. The first
    // frame is on time, which fixes the grid.
    let jitter = |k: i64| match k % 3 {
        1 => third,
        2 => -third,
        _ => 0,
    };
    assert_eq!(drops_with_jitter(60, 1, jitter), 0);
}

#[test]
fn pacer_late_frame_after_repeat_fills_the_next_slot() {
    let mut p = FramePacer::new(60);
    let i = p.interval_ns();
    assert!(p.accept(0));
    // Nothing arrived by the deadline: slot `i` repeats the last picture.
    assert!(p.accept(i));
    // The frame captured for that slot arrives late: it is the new picture of
    // the next one.
    assert!(p.accept(i + i * 2 / 5));
    assert_eq!(p.next_due_ns(), Some(3 * i));
    // A second frame that early is surplus.
    assert!(!p.accept(i + i * 2 / 5 + 1));
}

#[test]
fn pacer_takes_exactly_from_its_earliest_time() {
    let mut p = FramePacer::new(60);
    assert_eq!(p.earliest_ns(), None);
    assert!(p.accept(1_000));
    assert!(p.accept(2_000));
    // The capture discards what is older than this without asking.
    let earliest = p.earliest_ns().unwrap();
    assert!(!p.clone().accept(earliest - 1));
    assert!(p.accept(earliest));
}

#[test]
fn pacer_fast_source_still_drops_to_target() {
    // 3x faster than the target: roughly two of three frames are dropped.
    let mut p = FramePacer::new(60);
    let step = p.interval_ns() / 3;
    let kept = (0..300).filter(|k| p.accept(k * step)).count();
    assert!((95..=105).contains(&kept), "kept {kept}");
}

#[test]
fn pacer_limits_rate_without_drift() {
    // 144 Hz source -> 60 fps target over 1 s.
    let mut pacer = FramePacer::new(60);
    let src_interval = 1_000_000_000 / 144;
    let accepted = (0..144).filter(|i| pacer.accept(i * src_interval)).count();
    assert!((58..=62).contains(&accepted), "accepted {accepted}");

    // Source at or below target passes everything.
    let mut pacer = FramePacer::new(60);
    let step = 1_000_000_000 / 60;
    assert!((0..60).all(|i| pacer.accept(i * step)));
}

#[test]
fn pacer_resyncs_after_stall_without_burst() {
    let mut pacer = FramePacer::new(30);
    let step = 1_000_000_000 / 30;
    assert!(pacer.accept(0));
    // 1 s stall, then frames arrive at 120 Hz.
    let base = 1_000_000_000;
    let accepted = (0..12)
        .filter(|i| pacer.accept(base + i * 1_000_000_000 / 120))
        .count();
    assert!(accepted <= 4, "burst of {accepted}");
    assert!(accepted >= 2);
    let _ = step;
}

#[test]
fn cfr_clock_removes_jitter_and_is_strictly_increasing() {
    let mut clock = CfrClock::new(60);
    // Jittery real timestamps around a 16.67 ms cadence (±5 ms).
    let jitter = [0i64, 4, -5, 3, -2, 5, -4, 1, 0, -3, 2, 5];
    let mut prev: Option<i64> = None;
    for (i, j) in jitter.iter().enumerate() {
        let raw = (i as i64 * 1_000_000_000 / 60 + j * 1_000_000).max(0);
        let (pts, dur) = clock.assign(raw);
        assert_eq!(pts, clock.slot_ns(i as i64), "frame {i}");
        assert!((16_666_666..=16_666_667).contains(&dur));
        if let Some(p) = prev {
            assert!(pts > p);
        }
        prev = Some(pts);
    }
}

#[test]
fn cfr_clock_resolves_collisions_and_keeps_stall_gaps() {
    let mut clock = CfrClock::new(30);
    let step = 1_000_000_000 / 30;
    assert_eq!(clock.assign(0).0, 0);
    // Two frames landing on the same slot are pushed to consecutive slots.
    assert_eq!(clock.assign(step / 10).0, clock.slot_ns(1));
    assert_eq!(clock.assign(step / 10).0, clock.slot_ns(2));
    // A 1 s stall leaves a gap of whole frames, never a fractional one.
    let (pts, _) = clock.assign(1_000_000_000 + 7_000_000);
    assert_eq!(pts, clock.slot_ns(30));
    // Exactly representable ticks at 90 kHz for common rates.
    for fps in [24, 30, 60, 120, 144] {
        let c = CfrClock::new(fps);
        assert_eq!(c.slot_ns(i64::from(fps)), 1_000_000_000);
    }
}

/// Runs the pipeline's pacing decisions against a vblank source: refresh
/// `hz`, `loss` of the refreshes never delivered, delivery delayed by 0..=`jitter_ms`.
/// Returns `(encoded, repeated, skipped_slots)` over `secs` seconds.
fn simulate(fps: u32, hz: f64, loss: f64, jitter_ms: i64, secs: i64) -> (u64, u64, u64) {
    simulate_early(fps, hz, loss, jitter_ms, 0, secs)
}

/// [`simulate`] where each frame also arrives `lead_ms` before its own
/// timestamp: WGC stamps frames with the vblank that will show them.
fn simulate_early(
    fps: u32,
    hz: f64,
    loss: f64,
    jitter_ms: i64,
    lead_ms: i64,
    secs: i64,
) -> (u64, u64, u64) {
    let mut seed = 12345u64;
    let mut rnd = move || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as f64 / (1u64 << 31) as f64
    };
    let period = 1e9 / hz;
    // (capture pts, arrival time), in delivery order.
    let mut frames = Vec::new();
    let mut k = 0.0;
    while (k * period) < (secs * 1_000_000_000) as f64 {
        if rnd() >= loss {
            let pts = (k * period) as i64;
            // WGC delivers in order: a late frame holds back the ones behind it.
            let last = frames.last().map_or(0, |f: &(i64, i64)| f.1);
            let delay = (rnd() * jitter_ms as f64 * 1e6) as i64 - lead_ms * 1_000_000;
            frames.push((pts, last.max(pts + delay)));
        }
        k += 1.0;
    }
    run_grid(fps, hz, &frames, secs)
}

/// Feeds `(capture pts, arrival)` frames to the grid as the pipeline does,
/// with deadline repeats. Returns (encoded, repeated, skipped slots).
fn run_grid(fps: u32, hz: f64, frames: &[(i64, i64)], secs: i64) -> (u64, u64, u64) {
    let mut pacer = FramePacer::new(fps);
    let slack = repeat_slack_ns(pacer.interval_ns(), hz);
    let (mut encoded, mut repeated) = (0u64, 0u64);
    let mut now = 0i64;
    let mut i = 0;
    let end = secs * 1_000_000_000;
    while now < end && i < frames.len() {
        let deadline = pacer.next_due_ns().map_or(i64::MAX, |d| d + slack);
        if frames[i].1 <= deadline {
            let (pts, arrival) = frames[i];
            i += 1;
            now = now.max(arrival);
            for _ in 0..MAX_BACKFILL {
                let Some(slot) = pacer.hole_before(pts) else {
                    break;
                };
                assert!(pacer.accept(slot));
                encoded += 1;
                repeated += 1;
            }
            let before = pacer.next_due_ns();
            if pacer.accept(pts) && pacer.next_due_ns() != before {
                encoded += 1;
            }
        } else {
            now = deadline;
            let due = pacer.next_due_ns().unwrap();
            assert!(pacer.accept(due));
            encoded += 1;
            repeated += 1;
        }
    }
    (encoded, repeated, pacer.skipped_slots())
}

#[test]
fn recorded_stamps_from_a_180_hz_screen_lose_few_frames() {
    // Capture stamps of the benchmark's 60 fps workload on a 180 Hz screen, as
    // refreshes between frames (ADR-035). Frames arrive ~5 ms before them.
    const GAPS: &str = "\
        23332224324324323362224324323362224324324263622243\
        27243323332227243243323362422243243323333253242433\
        23324424324323362224324243323363433243326332522262\
        43326364324243233672727242336222372724323364242433";
    let refresh = 1_000_000_000 / 180;
    let mut pts = 0;
    let mut frames = vec![(0, 0)];
    for gap in GAPS.bytes() {
        pts += i64::from(gap - b'0') * refresh;
        frames.push((pts, pts - 5_000_000));
    }
    let (encoded, repeated, skipped) = run_grid(60, 180.0, &frames, 60);
    let dropped = frames.len() as u64 - (encoded - repeated);
    // Half an interval of tolerance dropped 5 of these.
    assert!(
        dropped <= 3,
        "dropped {dropped}, repeated {repeated} of {encoded}"
    );
    assert_eq!(skipped, 0);
}

#[test]
fn a_frame_delivered_late_still_gets_its_slot() {
    // Measured with a saturated GPU (ADR-047): a frame stamped 2 ms before its
    // slot reaches the engine 20 to 28 ms after that stamp. Repeating the
    // previous picture first made it look too old, and it was lost.
    let interval = 16_666_667;
    let ms = 1_000_000;
    for late in [20, 24, 28] {
        let mut frames = vec![(0, 0)];
        for k in 1..120 {
            let pts = k * interval - 2 * ms;
            let delay = if k % 10 == 0 { late } else { 5 };
            frames.push((pts, pts + delay * ms));
        }
        let (encoded, repeated, skipped) = run_grid(60, 180.0, &frames, 60);
        assert_eq!(
            encoded - repeated,
            frames.len() as u64,
            "{late} ms late: lost frames, repeated {repeated}"
        );
        assert_eq!((repeated, skipped), (0, 0), "{late} ms late");
    }
}

#[test]
fn pacer_holds_120_on_a_143_hz_source_with_lost_refreshes() {
    let (encoded, repeated, skipped) = simulate(120, 143.9, 0.10, 7, 60);
    let rate = encoded as f64 / 60.0;
    assert!(
        (119.5..=120.5).contains(&rate),
        "encoded {rate} fps rep {repeated} skip {skipped}"
    );
    assert_eq!(skipped, 0, "repeated {repeated}");
    // A clean source needs no repeats at all.
    let (encoded, repeated, skipped) = simulate(120, 143.9, 0.0, 0, 60);
    assert!((119.5..=120.5).contains(&(encoded as f64 / 60.0)));
    assert_eq!((repeated, skipped), (0, 0));
}

#[test]
fn irregular_source_with_early_delivery_stays_constant_frame_rate() {
    // 60 fps on 60 Hz, a quarter of the refreshes without a new frame, and
    // frames delivered ~10 ms early (measured on Intel UHD): no holes.
    for loss in [0.25, 0.5] {
        let (encoded, repeated, skipped) = simulate_early(60, 60.0, loss, 2, 10, 60);
        let rate = encoded as f64 / 60.0;
        assert!(
            (59.5..=60.5).contains(&rate) && skipped == 0,
            "loss {loss}: encoded {rate} fps rep {repeated} skip {skipped}"
        );
    }
}

#[test]
fn holes_are_filled_only_when_encoding_has_time_to_spare() {
    let ms = Duration::from_millis;
    let frame = Duration::from_nanos(16_666_666);
    // Hardware encoder on the GPU path (~2 ms a frame).
    assert!(can_backfill(ms(2), ms(0), frame));
    assert!(can_backfill(ms(2), ms(12), frame));
    // One interval already went into this gap.
    assert!(!can_backfill(ms(2), ms(17), frame));
    // CPU conversion that eats most of a frame: repeats would only add to the backlog.
    assert!(!can_backfill(ms(9), ms(0), frame));
    assert!(!can_backfill(ms(120), ms(0), frame));
}

#[test]
fn one_slow_encode_does_not_stop_the_filling() {
    let frame = Duration::from_nanos(16_666_666);
    let mut typical = Duration::from_millis(2);
    // Quick Sync spikes of a few frames happen (64 ms measured).
    typical = typical_encode(typical, Duration::from_millis(40));
    assert!(can_backfill(typical, Duration::ZERO, frame), "{typical:?}");
    // A lasting slowdown does stop it.
    for _ in 0..20 {
        typical = typical_encode(typical, Duration::from_millis(40));
    }
    assert!(!can_backfill(typical, Duration::ZERO, frame), "{typical:?}");
}

#[test]
fn a_repeat_waits_for_late_deliveries_slow_targets_and_slow_screens() {
    // Fast targets and screens wait for a late delivery all the same.
    assert_eq!(repeat_slack_ns(16_666_666, 180.0), 33_333_333);
    assert_eq!(repeat_slack_ns(8_333_333, 143.0), 33_333_333);
    // A 24 fps target waits a whole interval.
    assert_eq!(repeat_slack_ns(41_666_666, 180.0), 41_666_666);
    // A 30 Hz screen waits one and a half of its refreshes.
    let s = repeat_slack_ns(16_666_666, 30.0);
    assert!((49_900_000..=50_100_000).contains(&s), "{s}");
}

#[test]
fn repeat_timeout_scales_with_fps() {
    let t = repeat_timeout(60);
    assert!(t >= Duration::from_micros(24_900) && t <= Duration::from_micros(25_100));
    assert!(repeat_timeout(240) >= Duration::from_millis(5));
}
