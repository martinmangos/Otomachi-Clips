//! The probe process: measures the requested codecs and reports each step on
//! standard output.

use std::io::Write;

use otomachi_common::Codec;
use otomachi_encoder_win::{ProbeStep, Route, RouteId, probe_codec};

use super::CODECS;
use super::protocol::{CodecRecord, ProbeLine, ProbeRequest, RouteKind, StoredRoute};

pub(crate) fn to_stored(id: &RouteId) -> StoredRoute {
    StoredRoute {
        backend: id.backend.clone(),
        route: match id.route {
            Route::HardwareTexture => RouteKind::Texture,
            Route::HardwareMemory => RouteKind::Memory,
            Route::Software => RouteKind::Software,
        },
    }
}

pub(crate) fn to_route_id(stored: &StoredRoute) -> RouteId {
    RouteId {
        backend: stored.backend.clone(),
        route: match stored.route {
            RouteKind::Texture => Route::HardwareTexture,
            RouteKind::Memory => Route::HardwareMemory,
            RouteKind::Software => Route::Software,
        },
    }
}

/// Writes one line and flushes it: it must be out before the driver is called.
fn report(line: &ProbeLine) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    serde_json::to_writer(&mut out, line)?;
    out.write_all(b"\n")?;
    out.flush()
}

/// Debug builds only: `OTOMACHI_PROBE_CRASH=<codec>:<route kind>` kills the
/// process when it reaches that route, to test that the engine survives it.
fn crash_if_requested(codec: Codec, route: &StoredRoute) {
    if !cfg!(debug_assertions) {
        return;
    }
    let wanted = format!("{}:{:?}", codec.as_str(), route.route).to_ascii_lowercase();
    if std::env::var("OTOMACHI_PROBE_CRASH").is_ok_and(|v| v == wanted) {
        std::process::abort();
    }
}

fn measure_codec(codec: Codec, request: &ProbeRequest) -> CodecRecord {
    let name = codec.as_str().to_string();
    let skip: Vec<RouteId> = request
        .skip
        .iter()
        .filter(|c| c.codec == name)
        .map(|c| to_route_id(&c.route))
        .collect();
    let mut on_step = |step: &ProbeStep| {
        if let ProbeStep::Trying(id) = step {
            let route = to_stored(id);
            // A parent that went away ends the process on the next write.
            let _ = report(&ProbeLine::Trying {
                codec: name.clone(),
                route: route.clone(),
            });
            crash_if_requested(codec, &route);
        }
    };
    match probe_codec(codec, &skip, &mut on_step) {
        Ok(found) => CodecRecord {
            codec: name,
            pixels_per_second: found.best.as_ref().map(|(_, speed)| *speed),
            best: found.best.map(|(id, _)| to_stored(&id)),
            error: found.error,
        },
        Err(e) => CodecRecord {
            codec: name,
            best: None,
            pixels_per_second: None,
            error: Some(e.to_string()),
        },
    }
}

/// Runs the probe described by `request` (JSON).
///
/// # Errors
/// When the request is not valid or standard output is gone.
pub fn run(request: &str) -> Result<(), Box<dyn std::error::Error>> {
    let request: ProbeRequest = serde_json::from_str(request)?;
    for codec in CODECS {
        if request.codecs.iter().any(|c| c == codec.as_str()) {
            report(&ProbeLine::Codec(measure_codec(codec, &request)))?;
        }
    }
    report(&ProbeLine::Finished)?;
    Ok(())
}
