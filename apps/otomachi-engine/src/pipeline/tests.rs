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
fn nothing_is_encoded_larger_than_its_codec_takes() {
    use otomachi_common::{Codec, OutputResolution as R};
    let native = |w, h, codec| encoded_size(w, h, R::Native, codec);
    // Two screens of 1920 and 2560 as one picture: refused at full size.
    assert_eq!(native(4480, 1440, Codec::H264), (4096, 1316));
    assert_eq!(native(5120, 1440, Codec::H264), (4096, 1152));
    assert_eq!(native(5120, 2880, Codec::H264), (4096, 2304));
    assert_eq!(native(1440, 5120, Codec::H264), (1152, 4096));
    // What fits is left as it is, and so is what the other formats take.
    for (w, h) in [(2560, 1440), (3840, 2160), (4096, 2304), (2160, 3840)] {
        assert_eq!(native(w, h, Codec::H264), (w, h));
    }
    assert_eq!(native(5120, 1440, Codec::Hevc), (5120, 1440));
    assert_eq!(native(5120, 1440, Codec::Av1), (5120, 1440));
    // The chosen output size still applies first.
    assert_eq!(
        encoded_size(4480, 1440, R::P1080, Codec::H264),
        fit_size(4480, 1440, R::P1080)
    );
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
