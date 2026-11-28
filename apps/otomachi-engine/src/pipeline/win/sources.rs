//! Listing, resolving and checking capture sources.

use super::*;

/// Monitors, then the programs with a window (`monitor:N` / `process:<exe>`),
/// as the source picker shows them.
///
/// # Errors
/// Propagates enumeration failures.
pub fn real_sources() -> Result<Vec<CaptureSourceInfo>, OtomachiError> {
    let mut out = catalog::monitor_entries(&enumerate_monitors()?, &monitor_models());
    out.extend(catalog::window_entries(&listable_windows()?));
    Ok(out)
}

/// What `spec` would capture right now, without changing anything.
///
/// # Errors
/// When the spec is invalid or its program has no window on screen.
pub fn peek_source(spec: &str) -> Result<CaptureSource, OtomachiError> {
    match parse_dynamic_source(spec) {
        Some(dynamic) => resolve_dynamic(&dynamic),
        None => resolve_source(parse_source(spec)?),
    }
}

/// The monitor Windows has as its main one right now.
fn primary_monitor() -> Result<CaptureSource, OtomachiError> {
    let monitors = enumerate_monitors()?;
    let m = monitors
        .iter()
        .find(|m| m.primary)
        .or_else(|| monitors.first())
        .ok_or_else(|| OtomachiError::Device("no monitors".into()))?;
    Ok(CaptureSource::Monitor {
        id: m.id,
        name: m.name.clone(),
    })
}

/// Resolves a [`DynamicSource`] to what it means right now. `Auto` without a
/// fullscreen foreground window falls back to the primary monitor. Called
/// every few seconds while followed, so it only logs at debug level.
///
/// # Errors
/// `process:` without a running capturable process, or enumeration failures.
pub fn resolve_dynamic(source: &DynamicSource) -> Result<CaptureSource, OtomachiError> {
    match source {
        DynamicSource::Process(exe) => Ok(CaptureSource::Application {
            pid: otomachi_capture_win::pid_of_exe(exe)?,
        }),
        DynamicSource::Primary => primary_monitor(),
        DynamicSource::Auto => {
            if let Some(pid) = otomachi_capture_win::foreground_fullscreen_pid() {
                debug!(pid, "auto source: the fullscreen foreground window");
                return Ok(CaptureSource::Application { pid });
            }
            debug!("auto source: no fullscreen foreground window, the primary monitor");
            primary_monitor()
        }
    }
}

/// Whether what `source` means can change while it is being captured.
const fn is_followed(source: &DynamicSource) -> bool {
    matches!(source, DynamicSource::Auto | DynamicSource::Primary)
}

/// What the watcher remembers between two checks.
#[derive(Default)]
struct Follow {
    /// The configured spec being followed.
    spec: String,
    current: Option<CaptureSource>,
    pending: Option<(CaptureSource, u32)>,
}

impl Follow {
    /// One check: restarts capture when the followed spec now means something
    /// else (see [`crate::pipeline::auto_should_switch`]).
    fn check(&mut self, service: &mut crate::service::EngineService) {
        use otomachi_common::EngineState;

        let spec = service.config().capture_source_id.clone();
        let Some(dynamic) = parse_dynamic_source(&spec).filter(is_followed) else {
            *self = Self::default();
            return;
        };
        if spec != self.spec {
            *self = Self {
                spec: spec.clone(),
                ..Self::default()
            };
        }
        if !matches!(service.state(), EngineState::Ready | EngineState::Capturing) {
            return;
        }
        let Ok(resolved) = resolve_dynamic(&dynamic) else {
            return;
        };
        // Seeded from what capture actually started with, so a change right
        // after the start is still noticed.
        let Some(current) = self
            .current
            .clone()
            .or_else(crate::pipeline::followed_target)
        else {
            return;
        };
        self.current = Some(current.clone());
        let alive = match &current {
            CaptureSource::Application { pid } => enumerate_windows()
                .map(|ws| ws.iter().any(|w| w.pid == *pid))
                .unwrap_or(true),
            _ => true,
        };
        // Only for a game does the monitor mean "nothing better": alt-tab
        // must not leave a game that is still running.
        let fallback =
            dynamic == DynamicSource::Auto && matches!(resolved, CaptureSource::Monitor { .. });
        if !crate::pipeline::auto_should_switch(
            &current,
            &resolved,
            fallback,
            alive,
            &mut self.pending,
        ) {
            return;
        }
        info!(source = %spec, from = ?current, to = ?resolved, "followed source changed, restarting capture");
        match service.set_source(&spec) {
            Ok(()) => self.current = Some(resolved),
            Err(err) => warn!("followed source: restart failed: {err}"),
        }
    }
}

/// While the configured source is `auto` or `primary`, re-resolves it every 2 s
/// and restarts capture (through `set_source`; the config keeps the spec) when
/// a game appears or goes away, or Windows gets another main monitor.
pub async fn watch_followed_source(
    service: std::sync::Arc<tokio::sync::Mutex<crate::service::EngineService>>,
) {
    let mut follow = Follow::default();
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        follow.check(&mut *service.lock().await);
    }
}

/// Resolves `window:<HWND>` (as listed by `GetSources`) to the window title
/// that `WgcCapture` looks up. Other sources are returned unchanged.
///
/// # Errors
/// Propagates window enumeration failures.
pub fn resolve_source(source: CaptureSource) -> Result<CaptureSource, OtomachiError> {
    if let CaptureSource::Window { name } = &source {
        if let Ok(hwnd) = name.parse::<isize>() {
            if let Some(w) = enumerate_windows()?.into_iter().find(|w| w.hwnd == hwnd) {
                return Ok(CaptureSource::Window { name: w.title });
            }
        }
    }
    Ok(source)
}

/// Real monitor/window source for `spec`, checked to exist right now.
///
/// Runs before any running pipeline is stopped, so a bad source is reported
/// without interrupting the current capture.
pub(super) fn validate_source(spec: &str) -> Result<CaptureSource, OtomachiError> {
    let dynamic = parse_dynamic_source(spec);
    let source = peek_source(spec)?;
    crate::pipeline::set_followed(dynamic.filter(is_followed).map(|_| source.clone()));
    let found = match &source {
        CaptureSource::Monitor { id, .. } => enumerate_monitors()?.iter().any(|m| m.id == *id),
        CaptureSource::Window { name } => {
            // Same matching rule as `WgcCapture`: exact title, then substring.
            let lower = name.to_lowercase();
            enumerate_windows()?
                .iter()
                .any(|w| w.title == *name || w.title.to_lowercase().contains(&lower))
        }
        // Resolved from a live window just now; WgcCapture re-checks on start.
        CaptureSource::Application { .. } => true,
    };
    if !found {
        return Err(OtomachiError::Capture(format!(
            "capture source not found: {spec}"
        )));
    }
    Ok(source)
}
