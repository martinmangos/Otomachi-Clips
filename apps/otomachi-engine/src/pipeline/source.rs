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

/// Source specs that need the OS to resolve: a program (`process:<exe>`), the
/// game (`auto`) or the main monitor (`primary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DynamicSource {
    /// Main window of the running process with this executable name.
    Process(String),
    /// Foreground window that covers its whole monitor (the game).
    Auto,
    /// The monitor Windows has as its main one.
    Primary,
}

/// Parses `process:<exe name>`, `auto` or `primary`; `None` for any other spec.
#[must_use]
pub fn parse_dynamic_source(spec: &str) -> Option<DynamicSource> {
    let spec = spec.trim();
    if spec.eq_ignore_ascii_case("auto") {
        return Some(DynamicSource::Auto);
    }
    if spec.eq_ignore_ascii_case("primary") {
        return Some(DynamicSource::Primary);
    }
    let (kind, rest) = spec.split_once(':')?;
    let exe = rest.trim();
    (kind == "process" && !exe.is_empty()).then(|| DynamicSource::Process(exe.to_string()))
}

pub(super) static FOLLOWED: std::sync::Mutex<Option<CaptureSource>> = std::sync::Mutex::new(None);

/// Records what a followed spec (`auto` or `primary`) meant when capture last
/// started (`None` for any other source). The watcher starts from it.
pub fn set_followed(target: Option<CaptureSource>) {
    *FOLLOWED.lock().unwrap_or_else(|e| e.into_inner()) = target;
}

/// What the followed spec is capturing right now, if the source is followed.
#[must_use]
pub fn followed_target() -> Option<CaptureSource> {
    FOLLOWED.lock().unwrap_or_else(|e| e.into_inner()).clone()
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
