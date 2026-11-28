//! Which source to capture: fixed, per process or automatic.

use otomachi_common::{CaptureSource, OtomachiError};

/// Parses `monitor:N` or `window:TITLE`.
///
/// # Errors
/// `OtomachiError::Config`-like input problems are reported as `Capture`.
pub fn parse_source(spec: &str) -> Result<CaptureSource, OtomachiError> {
    let (kind, rest) = spec.split_once(':').ok_or_else(|| {
        OtomachiError::Capture(format!(
            "invalid source '{spec}', expected monitor:N or window:TITLE"
        ))
    })?;
    match kind {
        "monitor" => {
            let id: u32 = rest.trim().parse().map_err(|_| {
                OtomachiError::Capture(format!("invalid monitor index '{rest}' in '{spec}'"))
            })?;
            Ok(CaptureSource::Monitor {
                id,
                name: format!("Monitor {id}"),
            })
        }
        "window" if !rest.is_empty() => Ok(CaptureSource::Window {
            name: rest.to_string(),
        }),
        _ => Err(OtomachiError::Capture(format!(
            "invalid source '{spec}', expected monitor:N or window:TITLE"
        ))),
    }
}

/// Source specs that need the OS to resolve (`process:<exe>`, `auto`); both end
/// up as `CaptureSource::Application { pid }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DynamicSource {
    /// Main window of the running process with this executable name.
    Process(String),
    /// Foreground window that covers its whole monitor (the game).
    Auto,
}

/// Parses `process:<exe name>` or `auto`; `None` for any other spec.
#[must_use]
pub fn parse_dynamic_source(spec: &str) -> Option<DynamicSource> {
    let spec = spec.trim();
    if spec.eq_ignore_ascii_case("auto") {
        return Some(DynamicSource::Auto);
    }
    let (kind, rest) = spec.split_once(':')?;
    let exe = rest.trim();
    (kind == "process" && !exe.is_empty()).then(|| DynamicSource::Process(exe.to_string()))
}

pub(super) static ACTIVE_AUTO: std::sync::Mutex<Option<CaptureSource>> =
    std::sync::Mutex::new(None);

/// Records what `auto` resolved to when capture last started (`None` for any
/// other source). The `auto` watcher seeds its current target from it.
pub fn set_active_auto(source: Option<CaptureSource>) {
    *ACTIVE_AUTO.lock().unwrap_or_else(|e| e.into_inner()) = source;
}

/// Target `auto` is capturing right now, if the active source is `auto`.
#[must_use]
pub fn active_auto() -> Option<CaptureSource> {
    ACTIVE_AUTO
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Consecutive identical checks before `auto` follows a new target.
pub const AUTO_STABLE_CHECKS: u32 = 2;

/// Decides whether the `auto` watcher restarts capture. `current` is the target
/// being captured, `resolved` what `auto` resolves to now. A different target
/// must win [`AUTO_STABLE_CHECKS`] checks in a row (`pending` keeps the count),
/// and a game whose window still exists is kept when `auto` falls back to the
/// monitor (alt-tab, loss of fullscreen).
pub fn auto_should_switch<T: PartialEq + Clone>(
    current: &T,
    resolved: &T,
    resolved_is_fallback: bool,
    current_alive: bool,
    pending: &mut Option<(T, u32)>,
) -> bool {
    if resolved == current || (resolved_is_fallback && current_alive) {
        *pending = None;
        return false;
    }
    let n = match pending {
        Some((t, n)) if t == resolved => *n + 1,
        _ => 1,
    };
    if n >= AUTO_STABLE_CHECKS {
        *pending = None;
        return true;
    }
    *pending = Some((resolved.clone(), n));
    false
}
