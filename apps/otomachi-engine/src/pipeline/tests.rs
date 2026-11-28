use std::sync::Arc;
use std::time::Duration;

use otomachi_common::OtomachiError;
use tokio::sync::Mutex;

use super::*;
use crate::service::EngineService;

#[test]
fn auto_switch_needs_two_stable_checks_and_keeps_a_live_game() {
    let (game, other, monitor) = ("game", "other", "mon");
    let mut p = None;
    // Game appears: first check waits, second switches.
    assert!(!auto_should_switch(&monitor, &game, false, true, &mut p));
    assert!(auto_should_switch(&monitor, &game, false, true, &mut p));
    // A flapping resolution never reaches two in a row.
    assert!(!auto_should_switch(&monitor, &game, false, true, &mut p));
    assert!(!auto_should_switch(&monitor, &other, false, true, &mut p));
    assert!(!auto_should_switch(&monitor, &game, false, true, &mut p));
    // Back on the current target resets the count.
    assert!(!auto_should_switch(&monitor, &monitor, true, true, &mut p));
    assert!(p.is_none());
    // Alt-tab: fallback to the monitor while the game window exists -> keep.
    for _ in 0..5 {
        assert!(!auto_should_switch(&game, &monitor, true, true, &mut p));
    }
    // Game window gone: go back to the monitor after two checks.
    assert!(!auto_should_switch(&game, &monitor, true, false, &mut p));
    assert!(auto_should_switch(&game, &monitor, true, false, &mut p));
    // Seeded target (monitor captured at start) vs a game that showed up at once.
    set_followed(Some(CaptureSource::Monitor {
        id: 0,
        name: "m".into(),
    }));
    let seed = followed_target().unwrap();
    let appeared = CaptureSource::Application { pid: 7 };
    let mut q = None;
    assert!(!auto_should_switch(&seed, &appeared, false, true, &mut q));
    assert!(auto_should_switch(&seed, &appeared, false, true, &mut q));
    set_followed(None);
    // Another fullscreen game replaces the current one even if it is alive.
    assert!(!auto_should_switch(&game, &other, false, true, &mut p));
    assert!(auto_should_switch(&game, &other, false, true, &mut p));
}

#[test]
fn parse_dynamic_sources() {
    assert_eq!(parse_dynamic_source("auto"), Some(DynamicSource::Auto));
    assert_eq!(parse_dynamic_source(" AUTO "), Some(DynamicSource::Auto));
    assert_eq!(
        parse_dynamic_source("primary"),
        Some(DynamicSource::Primary)
    );
    assert_eq!(
        parse_dynamic_source("process:game.exe"),
        Some(DynamicSource::Process("game.exe".into()))
    );
    assert_eq!(
        parse_dynamic_source("process: My Game.exe "),
        Some(DynamicSource::Process("My Game.exe".into()))
    );
    assert_eq!(parse_dynamic_source("process:"), None);
    assert_eq!(parse_dynamic_source("monitor:0"), None);
    assert_eq!(parse_dynamic_source("window:auto"), None);
}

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
fn pacer_late_frame_after_repeat_is_not_dropped() {
    let mut p = FramePacer::new(60);
    let i = p.interval_ns();
    assert!(p.accept(0));
    // Nothing arrived by `due + i/2`: repeat at that time.
    assert!(p.accept_repeat(i + i / 2));
    let due = p.next_due_ns();
    // A real frame captured just before the repeat arrives late: accepted
    // once, grid unchanged.
    assert!(p.accept(i + i * 2 / 5));
    assert_eq!(p.next_due_ns(), due);
    // A second early frame is a normal drop.
    assert!(!p.accept(i + i * 2 / 5 + 1));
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
fn parse_source_variants() {
    assert_eq!(
        parse_source("monitor:2").unwrap(),
        CaptureSource::Monitor {
            id: 2,
            name: "Monitor 2".into()
        }
    );
    assert_eq!(
        parse_source("window:Notepad: a").unwrap(),
        CaptureSource::Window {
            name: "Notepad: a".into()
        }
    );
    assert!(parse_source("monitor:x").is_err());
    assert!(parse_source("window:").is_err());
    assert!(parse_source("foo").is_err());
    assert!(parse_source("app:1").is_err());
}

#[test]
fn crop_even_is_noop_and_crop_odd_drops_edge() {
    let even: Vec<u8> = (0..4 * 2 * 2).map(|i| i as u8).collect();
    let (d, w, h) = crop_bgra_to_even(even.clone(), 2, 2);
    assert_eq!((w, h, d), (2, 2, even));

    // 3x3 -> 2x2; pixel value encodes (x,y) in the first byte.
    let mut src = Vec::new();
    for y in 0..3u8 {
        for x in 0..3u8 {
            src.extend_from_slice(&[y * 10 + x, 0, 0, 255]);
        }
    }
    let (d, w, h) = crop_bgra_to_even(src, 3, 3);
    assert_eq!((w, h), (2, 2));
    assert_eq!(d.len(), 2 * 2 * 4);
    let firsts: Vec<u8> = d.chunks(4).map(|p| p[0]).collect();
    assert_eq!(firsts, vec![0, 1, 10, 11]);

    let (d, w, h) = crop_bgra_to_even(vec![0; 4], 1, 1);
    assert_eq!((w, h), (0, 0));
    assert!(d.is_empty());
}

#[test]
fn fit_size_keeps_aspect_stays_even_and_never_upscales() {
    use otomachi_common::OutputResolution as R;
    assert_eq!(fit_size(2560, 1440, R::P1080), (1920, 1080));
    assert_eq!(fit_size(1920, 1080, R::P720), (1280, 720));
    assert_eq!(fit_size(3840, 2160, R::P720), (1280, 720));
    assert_eq!(fit_size(3440, 1440, R::P1080), (1920, 804));
    assert_eq!(fit_size(1366, 768, R::P720), (1280, 720));
    assert_eq!(fit_size(800, 1600, R::P720), (360, 720));
    // No upscale and native pass through.
    assert_eq!(fit_size(1920, 1080, R::P1080), (1920, 1080));
    assert_eq!(fit_size(1280, 720, R::P1080), (1280, 720));
    assert_eq!(fit_size(1024, 768, R::P720), (960, 720));
    assert_eq!(fit_size(640, 480, R::P720), (640, 480));
    assert_eq!(fit_size(3840, 2160, R::Native), (3840, 2160));
    for (w, h) in [(2560, 1440), (2000, 1002), (3000, 1998), (1922, 1082)] {
        for r in [R::P1080, R::P720] {
            let (ow, oh) = fit_size(w, h, r);
            assert!(
                ow % 2 == 0 && oh % 2 == 0 && ow >= 2 && oh >= 2,
                "{w}x{h} {r:?}"
            );
            let ratio = (f64::from(ow) / f64::from(oh)) / (f64::from(w) / f64::from(h));
            assert!((ratio - 1.0).abs() < 0.01, "{w}x{h} -> {ow}x{oh}");
        }
    }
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
fn stats_rates_are_per_second_deltas() {
    let prev = StatsSnapshot {
        frames_captured: 100,
        frames_encoded: 120,
        ..StatsSnapshot::default()
    };
    let now = StatsSnapshot {
        frames_captured: 1300,
        frames_encoded: 3720,
        frames_repeated: 2400,
        frames_dropped: 60,
        slow_encodes: 3,
        ..StatsSnapshot::default()
    };
    assert_eq!(
        super::stats_rates(&prev, &now, 60.0),
        [20.0, 60.0, 40.0, 1.0, 0.05, 0.0]
    );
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

/// Runner stub whose current generation is fixed.
struct FixedGeneration(u64);

impl CaptureRunner for FixedGeneration {
    fn restart(
        &mut self,
        _: &str,
        _: u32,
        _: u32,
        _: otomachi_common::Codec,
    ) -> Result<(), OtomachiError> {
        Ok(())
    }
    fn generation(&self) -> u64 {
        self.0
    }
    fn stop(&mut self) {}
}

#[tokio::test]
async fn forward_events_drops_stale_generations() {
    use otomachi_encoder::EncodedPacket;

    let dir = tempfile::tempdir().unwrap();
    let mut config = otomachi_common::EngineConfig::default();
    config.replay_duration_seconds = 5;
    config.target_fps = 30;
    let mut service = EngineService::new(config, dir.path()).unwrap();
    service.attach_capture_runner(Box::new(FixedGeneration(2)));
    service.start_replay().unwrap();
    let service = Arc::new(Mutex::new(service));

    let (tx, rx) = tokio::sync::mpsc::channel(16);
    let forwarder = tokio::spawn(forward_events(rx, Arc::clone(&service)));

    let packet = |pts: i64| {
        PipelineEvent::Packet(EncodedPacket {
            pts_ns: pts,
            duration: Duration::from_millis(33),
            data: vec![0, 0, 0, 1, 0x65],
            is_keyframe: pts == 0,
        })
    };
    // Generation 1 was replaced by generation 2: its events must be ignored.
    tx.send((1, packet(0))).await.unwrap();
    tx.send((2, packet(0))).await.unwrap();
    tx.send((1, packet(33_000_000))).await.unwrap();
    tx.send((2, packet(33_000_000))).await.unwrap();
    drop(tx);
    forwarder.await.unwrap();

    // 2 packets out of a 150-packet buffer (5 s x 30 fps) = 1.3 %.
    let usage = service.lock().await.status().buffer_usage_percent;
    assert_eq!(usage, 1.3);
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
                assert!(pacer.accept_repeat(slot));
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
            assert!(pacer.accept_repeat(due));
            encoded += 1;
            repeated += 1;
        }
    }
    (encoded, repeated, pacer.skipped_slots())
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
fn repeat_slack_is_at_least_one_and_a_half_refreshes() {
    // 120 fps on 143 Hz: ~10.4 ms (above interval / 2 = 4.2 ms).
    let s = repeat_slack_ns(8_333_333, 143.0);
    assert!((10_000_000..=10_600_000).contains(&s), "{s}");
    // 30 fps: half an interval (16.7 ms) wins.
    assert_eq!(repeat_slack_ns(33_333_333, 143.0), 16_666_666);
}

#[test]
fn repeat_timeout_scales_with_fps() {
    let t = repeat_timeout(60);
    assert!(t >= Duration::from_micros(24_900) && t <= Duration::from_micros(25_100));
    assert!(repeat_timeout(240) >= Duration::from_millis(5));
}
