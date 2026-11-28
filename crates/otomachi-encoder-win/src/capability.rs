//! What each codec can really do on this PC (ADR-033).
//!
//! No list of cards: the routes of the capture adapter are tried and measured
//! on the PC itself. The speed is kept in pixels per second, so one
//! measurement answers for any resolution and frame rate.
//!
//! A driver may close the process while it is probed. Run this in a process of
//! its own and pass the route that was being tried in `skip` next time.

use std::time::Duration;

use otomachi_common::{Codec, OtomachiError};

use crate::adapter::{Adapter, video_device};
use crate::encoder::{ladder_for, open_attempt};
use crate::ladder::{RouteId, RoutePreference};
use crate::measure::measure;
use crate::mf::MfRuntime;
use crate::settings::{EncoderOptions, EncoderSettings};

/// Size and rate of the measurement.
const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const FPS: u32 = 60;
const BITRATE_KBPS: u32 = 16_000;
/// Measurement time of one route (at least one second of video).
const MEASURE_FOR: Duration = Duration::from_secs(1);
/// Room a route needs above its target: the game competes for the same GPU.
const HEADROOM: f64 = 1.25;
/// How much faster a lower route must be to replace a higher one when neither
/// is fast enough. Higher routes cost less CPU, and measurements vary.
const CLEARLY_FASTER: f64 = 1.15;

/// Whether `pixels_per_second` is enough for `width`x`height` at `fps` with
/// headroom for the game.
#[must_use]
pub fn sustains(pixels_per_second: u64, width: u32, height: u32, fps: u32) -> bool {
    let needed = u64::from(width) * u64::from(height) * u64::from(fps);
    pixels_per_second as f64 >= needed as f64 * HEADROOM
}

/// Progress of a probe. `Trying` is reported before the driver is called, so
/// whoever watches knows which route to blame if the process dies.
#[derive(Debug, Clone, PartialEq)]
pub enum ProbeStep {
    /// The route is about to be opened and measured.
    Trying(RouteId),
    /// It failed.
    Rejected(RouteId, String),
    /// It encodes this many pixels per second.
    Measured(RouteId, u64),
}

/// What a codec can do on the capture adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecCapability {
    /// The route to use and its speed in pixels per second; `None` when no
    /// hardware route encodes.
    pub best: Option<(RouteId, u64)>,
    /// Why the last route failed, when none works.
    pub error: Option<String>,
}

/// Measured routes, in ladder order: the first fast enough one wins. When none
/// is, the highest one that no lower route clearly beats.
fn pick<A>(
    attempts: impl IntoIterator<Item = A>,
    mut try_one: impl FnMut(A) -> Option<(RouteId, u64)>,
) -> Option<(RouteId, u64)> {
    let mut fastest: Option<(RouteId, u64)> = None;
    for attempt in attempts {
        let Some((id, speed)) = try_one(attempt) else {
            continue;
        };
        let enough = sustains(speed, WIDTH, HEIGHT, FPS);
        let replaces = |best: u64| enough || speed as f64 > best as f64 * CLEARLY_FASTER;
        if fastest.as_ref().is_none_or(|(_, best)| replaces(*best)) {
            fastest = Some((id, speed));
        }
        if enough {
            break;
        }
    }
    fastest
}

/// Tries the hardware routes of `codec` with a device on the default adapter,
/// where the capture runs. Software encoding is the user's choice and is not
/// probed. Takes a few seconds; only synthetic frames are used.
///
/// # Errors
/// When Media Foundation or Direct3D cannot start. Failing routes are part of
/// the result.
pub fn probe_codec(
    codec: Codec,
    skip: &[RouteId],
    on_step: &mut dyn FnMut(&ProbeStep),
) -> Result<CodecCapability, OtomachiError> {
    let _mf = MfRuntime::start()?;
    let device = video_device(None)?;
    let adapter = Adapter::of_device(&device)?;
    let settings = EncoderSettings {
        width: WIDTH,
        height: HEIGHT,
        fps: FPS,
        bitrate_kbps: BITRATE_KBPS,
        gop_frames: FPS,
        codec,
    };
    let options = EncoderOptions {
        device: Some(device.clone()),
        software: false,
        preference: RoutePreference {
            first: None,
            skip: skip.to_vec(),
        },
        ..EncoderOptions::default()
    };
    let mut error = None;
    let best = pick(ladder_for(&settings, &options, Some(&adapter)), |attempt| {
        let id = RouteId {
            backend: attempt.candidate.name.clone(),
            route: attempt.route,
        };
        on_step(&ProbeStep::Trying(id.clone()));
        let measured = open_attempt(&attempt, settings, &options)
            .and_then(|mut session| measure(&mut session, &device, MEASURE_FOR));
        match measured {
            Ok(throughput) => {
                let pixels = u64::from(WIDTH) * u64::from(HEIGHT);
                let speed = (throughput.fps * pixels as f64) as u64;
                on_step(&ProbeStep::Measured(id.clone(), speed));
                Some((id, speed))
            }
            Err(e) => {
                error = Some(e.to_string());
                on_step(&ProbeStep::Rejected(id, e.to_string()));
                None
            }
        }
    });
    let error = if best.is_some() {
        None
    } else {
        Some(error.unwrap_or_else(|| "no hardware encoder".into()))
    };
    Ok(CodecCapability { best, error })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ladder::Route;

    /// Pixels per second of 1080p60.
    const BASELINE: u64 = 1920 * 1080 * 60;

    fn route(name: &str) -> RouteId {
        RouteId {
            backend: name.into(),
            route: Route::HardwareTexture,
        }
    }

    /// Runs `pick` over `(name, speed)` pairs; `None` speed is a failed route.
    fn run(routes: &[(&str, Option<u64>)]) -> (Option<String>, usize) {
        let mut tried = 0;
        let best = pick(routes, |(name, speed)| {
            tried += 1;
            speed.map(|s| (route(name), s))
        });
        (best.map(|(id, _)| id.backend), tried)
    }

    #[test]
    fn the_first_route_with_headroom_wins_without_trying_the_rest() {
        let fast = BASELINE * 2;
        let result = run(&[
            ("broken", None),
            ("first", Some(fast)),
            ("faster", Some(fast * 2)),
        ]);
        assert_eq!(result, (Some("first".into()), 2));
    }

    #[test]
    fn a_slow_first_route_yields_to_a_fast_later_one() {
        let result = run(&[("slow", Some(BASELINE / 2)), ("fast", Some(BASELINE * 3))]);
        assert_eq!(result, (Some("fast".into()), 2));
    }

    #[test]
    fn when_every_route_is_slow_the_fastest_is_kept() {
        let result = run(&[("a", Some(10)), ("b", Some(30)), ("c", Some(20))]);
        assert_eq!(result, (Some("b".into()), 3));
        assert_eq!(run(&[("a", None)]), (None, 1));
    }

    #[test]
    fn measurement_noise_does_not_move_a_slow_codec_down_the_ladder() {
        let result = run(&[("textures", Some(1000)), ("memory", Some(1100))]);
        assert_eq!(result, (Some("textures".into()), 2));
        let barely_enough = BASELINE * 5 / 4;
        let result = run(&[
            ("slow", Some(barely_enough - 1)),
            ("enough", Some(barely_enough)),
        ]);
        assert_eq!(result, (Some("enough".into()), 2));
    }

    #[test]
    fn headroom_is_required_and_scales_with_the_target() {
        assert!(!sustains(BASELINE, 1920, 1080, 60));
        assert!(sustains(BASELINE * 5 / 4, 1920, 1080, 60));
        assert!(sustains(BASELINE * 5 / 4, 1280, 720, 120));
        assert!(!sustains(BASELINE * 2, 3840, 2160, 60));
    }
}
