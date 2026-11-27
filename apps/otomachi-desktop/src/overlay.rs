//! Aviso "Clip guardado": ventana Tauri pequeña, transparente y sin foco, que
//! aparece unos segundos en la esquina superior derecha del monitor principal.
//!
//! Se muestra con `ShowWindow(SW_SHOWNOACTIVATE)` para no quitar el foco al
//! juego, es transparente a los clics y se excluye de la captura (WGC) para que
//! no acabe dentro del siguiente clip. No hay inyección en procesos (spec §17 R9):
//! se ve sobre juegos en ventana o sin bordes; el pantalla completa exclusivo
//! puede taparlo (límite de Windows).

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use otomachi_ipc::EngineStatus;
use serde::Serialize;
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder,
};

use crate::{AppState, prefs};

const LABEL: &str = "overlay";
// The window is larger than the 340x68 card so the CSS shadow is not clipped.
const WIDTH: f64 = 372.0;
const HEIGHT: f64 = 100.0;
const MARGIN: f64 = 8.0;
/// Hold time (the page's progress bar lasts the same) and fade-out time (matches the CSS).
const SHOW_FOR: Duration = Duration::from_secs(3);
const OUT_FOR: Duration = Duration::from_millis(260);

/// Increments on every show so an older timer never hides a newer notice.
static GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Show {
    /// `"ok"`, `"error"` or `"busy"` (upload in progress).
    pub kind: &'static str,
    pub title: String,
    pub detail: String,
}

/// Remembers the last status seen by the poller; the first one only initializes it.
#[derive(Debug, Default)]
pub struct Tracker {
    seen: Option<(u64, Option<String>)>,
}

impl Tracker {
    /// Engine offline: the next status is a fresh start and must not trigger.
    pub fn reset(&mut self) {
        self.seen = None;
    }

    /// Decides whether this status is a new save (counter up) or a new failure
    /// (`last_save_error` changed to a message). An identical repeated error text
    /// cannot be told apart from the previous one and is not shown again.
    pub fn observe(&mut self, status: &EngineStatus) -> Option<Show> {
        let now = (status.clips_saved, status.last_save_error.clone());
        let (count, error) = self.seen.replace(now)?;
        if status.clips_saved > count {
            Some(saved(status))
        } else if status.last_save_error.is_some() && status.last_save_error != error {
            Some(Show {
                kind: "error",
                title: "No se pudo guardar".to_string(),
                detail: status.last_save_error.clone().unwrap_or_default(),
            })
        } else {
            None
        }
    }
}

fn saved(status: &EngineStatus) -> Show {
    let length = status
        .last_clip
        .as_ref()
        .map_or(status.replay_duration_seconds, |clip| {
            clip.duration_seconds.round() as u32
        });
    Show {
        kind: "ok",
        title: "Clip guardado".to_string(),
        detail: format!("Últimos {} · {} fps", fmt_length(length), status.fps),
    }
}

fn fmt_length(seconds: u32) -> String {
    match (seconds / 60, seconds % 60) {
        (0, s) => format!("{s} s"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
    }
}

/// Creates the hidden, click-through, capture-excluded overlay window.
pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("overlay.html".into()))
        .title("OtomachiClips aviso")
        .inner_size(WIDTH, HEIGHT)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .focusable(false)
        .resizable(false)
        .shadow(false)
        .visible(false)
        .build()?;
    window.set_ignore_cursor_events(true)?;
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
        };
        // SAFETY: hwnd belongs to our live window.
        if let Err(err) = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) } {
            tracing::warn!(%err, "overlay could not be excluded from capture");
        }
    }
    Ok(())
}

/// Shows the notice and plays the sound, each only when its preference is on.
pub fn notify(app: &AppHandle, show: Show) {
    let state = app.state::<AppState>();
    let prefs = prefs::load(&prefs::path_for(&state.config_path));
    if prefs.sound {
        let ok = show.kind == "ok";
        // Missing voice files mean silence: never a Windows system sound.
        let _ = crate::sounds::play_result(ok, &show.detail, prefs.sound_volume);
    }
    if prefs.overlay {
        display(app, show);
    }
}

/// Upload in progress: stays up (no hide timer) until `show_result` replaces it.
pub fn show_busy(app: &AppHandle, percent: u8) {
    let state = app.state::<AppState>();
    if prefs::load(&prefs::path_for(&state.config_path)).overlay {
        let detail = if percent == 0 {
            "Preparando…".to_string()
        } else {
            format!("{percent} %")
        };
        display(
            app,
            Show {
                kind: "busy",
                title: "Subiendo…".to_string(),
                detail,
            },
        );
    }
}

/// Final notice of an upload (no sound: the save voice already played).
pub fn show_result(app: &AppHandle, show: Show) {
    let state = app.state::<AppState>();
    if prefs::load(&prefs::path_for(&state.config_path)).overlay {
        display(app, show);
    }
}

fn display(app: &AppHandle, show: Show) {
    let Some(window) = app.get_webview_window(LABEL) else {
        return;
    };
    let id = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    if let Ok(Some(monitor)) = window.primary_monitor() {
        let scale = monitor.scale_factor();
        let (origin, size) = (monitor.position(), monitor.size());
        let width = (WIDTH * scale) as u32;
        let _ = window.set_size(PhysicalSize::new(width, (HEIGHT * scale) as u32));
        let x = origin.x + size.width as i32 - width as i32 - (MARGIN * scale) as i32;
        let _ = window.set_position(PhysicalPosition::new(x, origin.y + (MARGIN * scale) as i32));
    }
    let _ = window.set_always_on_top(true);
    set_visible(&window, true);
    // The page plays "in" only if the card is not already in; a repeat just restarts the hold.
    let _ = app.emit_to(LABEL, "overlay-show", &show);
    if show.kind == "busy" {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(SHOW_FOR).await;
        if GENERATION.load(Ordering::Relaxed) != id {
            return;
        }
        let _ = app.emit_to(LABEL, "overlay-hide", ());
        tokio::time::sleep(OUT_FOR).await;
        if GENERATION.load(Ordering::Relaxed) == id {
            set_visible(&window, false);
        }
    });
}

/// Shown/hidden via raw `ShowWindow` (`SW_SHOWNOACTIVATE` never takes focus); tao
/// would think it is already hidden, so `window.hide()` would be a no-op.
fn set_visible(window: &tauri::WebviewWindow, visible: bool) {
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow};
        // SAFETY: hwnd belongs to our live window.
        let _ = unsafe { ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
    }
    #[cfg(not(windows))]
    let _ = if visible {
        window.show()
    } else {
        window.hide()
    };
}

#[cfg(test)]
mod tests {
    use otomachi_ipc::LastClip;

    use super::*;

    fn status(saved: u64, error: Option<&str>) -> EngineStatus {
        EngineStatus {
            state: "Capturing".into(),
            fps: 60,
            bitrate_kbps: 16000,
            replay_duration_seconds: 120,
            buffer_usage_percent: 0.0,
            is_recording: true,
            encoder: None,
            encoder_hardware: None,
            last_error: None,
            codec: None,
            hotkey: String::new(),
            hotkey_registered: true,
            encoder_adapter: None,
            gpu_path: None,
            capture_target: None,
            clips_saved: saved,
            last_clip: Some(LastClip {
                id: "a".into(),
                path: "a.mp4".into(),
                duration_seconds: 120.2,
                source: "hotkey".into(),
            }),
            last_save_error: error.map(str::to_string),
            warning: None,
        }
    }

    #[test]
    fn first_status_only_initializes() {
        let mut tracker = Tracker::default();
        assert_eq!(tracker.observe(&status(5, Some("old"))), None);
        assert_eq!(tracker.observe(&status(5, Some("old"))), None);
    }

    #[test]
    fn counter_increase_shows_saved_clip() {
        let mut tracker = Tracker::default();
        tracker.observe(&status(1, None));
        let show = tracker.observe(&status(2, None)).unwrap();
        assert_eq!(show.kind, "ok");
        assert_eq!(show.title, "Clip guardado");
        assert_eq!(show.detail, "Últimos 2 min · 60 fps");
    }

    #[test]
    fn new_error_shows_failure_once() {
        let mut tracker = Tracker::default();
        tracker.observe(&status(1, None));
        let show = tracker.observe(&status(1, Some("buffer vacío"))).unwrap();
        assert_eq!((show.kind, show.detail.as_str()), ("error", "buffer vacío"));
        assert_eq!(tracker.observe(&status(1, Some("buffer vacío"))), None);
    }

    #[test]
    fn reset_and_engine_restart_do_not_trigger() {
        let mut tracker = Tracker::default();
        tracker.observe(&status(7, None));
        tracker.reset();
        assert_eq!(tracker.observe(&status(0, None)), None);
        assert_eq!(tracker.observe(&status(0, None)), None);
        tracker.observe(&status(9, None));
        assert_eq!(tracker.observe(&status(0, None)), None);
    }

    #[test]
    fn lengths_are_readable() {
        assert_eq!(fmt_length(30), "30 s");
        assert_eq!(fmt_length(90), "1 min 30 s");
    }
}
