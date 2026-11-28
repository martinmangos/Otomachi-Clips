//! Listing, resolving and checking capture sources.

use super::*;

/// Real monitors and windows as IPC `CaptureSourceInfo` (`monitor:N` / `process:<exe>`).
///
/// # Errors
/// Propagates enumeration failures.
pub fn real_sources() -> Result<Vec<CaptureSourceInfo>, OtomachiError> {
    let mut out = Vec::new();
    for m in enumerate_monitors()? {
        out.push(CaptureSourceInfo {
            id: format!("monitor:{}", m.id),
            name: format!(
                "{}{} ({})",
                if m.primary { "Primary " } else { "" },
                m.name,
                m.id
            ),
            kind: SourceKind::Monitor,
            resolution: Some((m.width, m.height)),
        });
    }
    // One entry per executable: the id is the `process:<exe>` spec (re-resolved
    // on every restart), never a pid or HWND.
    let mut seen = std::collections::HashSet::new();
    for w in enumerate_windows()? {
        let Some(exe) = otomachi_capture_win::exe_name_of_pid(w.pid) else {
            continue;
        };
        if !seen.insert(exe.to_lowercase()) {
            continue;
        }
        out.push(CaptureSourceInfo {
            id: format!("process:{exe}"),
            name: format!("Ventana: {} ({exe})", w.title),
            kind: SourceKind::Window,
            resolution: None,
        });
    }
    Ok(out)
}

/// Resolves a [`DynamicSource`] to `Application { pid }`. `Auto` without a
/// fullscreen foreground window falls back to the primary monitor.
///
/// # Errors
/// `process:` without a running capturable process, or enumeration failures.
pub fn resolve_dynamic(source: &DynamicSource) -> Result<CaptureSource, OtomachiError> {
    match source {
        DynamicSource::Process(exe) => Ok(CaptureSource::Application {
            pid: otomachi_capture_win::pid_of_exe(exe)?,
        }),
        DynamicSource::Auto => {
            if let Some(pid) = otomachi_capture_win::foreground_fullscreen_pid() {
                info!(
                    pid,
                    "auto source: capturing the fullscreen foreground window"
                );
                return Ok(CaptureSource::Application { pid });
            }
            let monitors = enumerate_monitors()?;
            let m = monitors
                .iter()
                .find(|m| m.primary)
                .or_else(|| monitors.first())
                .ok_or_else(|| OtomachiError::Device("no monitors".into()))?;
            info!("auto source: no fullscreen foreground window, using the primary monitor");
            Ok(CaptureSource::Monitor {
                id: m.id,
                name: m.name.clone(),
            })
        }
    }
}

/// While the configured source is `auto`, re-resolves it every 2 s and
/// restarts capture (through `set_source`, config keeps `auto`) when the
/// game appears or goes away. See [`crate::pipeline::auto_should_switch`].
pub async fn watch_auto_source(
    service: std::sync::Arc<tokio::sync::Mutex<crate::service::EngineService>>,
) {
    use otomachi_common::EngineState;
    let mut current: Option<CaptureSource> = None;
    let mut pending = None;
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let mut guard = service.lock().await;
        let is_auto =
            parse_dynamic_source(&guard.config().capture_source_id) == Some(DynamicSource::Auto);
        if !is_auto {
            current = None;
            pending = None;
            continue;
        }
        if !matches!(guard.state(), EngineState::Ready | EngineState::Capturing) {
            continue;
        }
        let Ok(resolved) = resolve_dynamic(&DynamicSource::Auto) else {
            continue;
        };
        // Seeded from what capture actually started with, so a game that
        // appeared right after the start is still noticed.
        let Some(cur) = current.clone().or_else(crate::pipeline::active_auto) else {
            continue;
        };
        current = Some(cur.clone());
        let alive = match &cur {
            CaptureSource::Application { pid } => enumerate_windows()
                .map(|ws| ws.iter().any(|w| w.pid == *pid))
                .unwrap_or(true),
            _ => true,
        };
        let fallback = matches!(resolved, CaptureSource::Monitor { .. });
        if crate::pipeline::auto_should_switch(&cur, &resolved, fallback, alive, &mut pending) {
            info!(from = ?cur, to = ?resolved, "auto source: target changed, restarting capture");
            match guard.set_source("auto") {
                Ok(()) => current = Some(resolved),
                Err(err) => warn!("auto source: restart failed: {err}"),
            }
        }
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
    let source = match &dynamic {
        Some(d) => resolve_dynamic(d)?,
        None => resolve_source(parse_source(spec)?)?,
    };
    crate::pipeline::set_active_auto(
        (dynamic == Some(DynamicSource::Auto)).then(|| source.clone()),
    );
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
