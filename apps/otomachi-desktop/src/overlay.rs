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
const WIDTH: f64 = 340.0;
const HEIGHT: f64 = 68.0;
const MARGIN: f64 = 24.0;
const SHOW_FOR: Duration = Duration::from_secs(3);

/// Increments on every show so an older timer never hides a newer notice.
static GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Show {
    /// `"ok"` or `"error"`.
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
                title: "✗ No se pudo guardar".to_string(),
                detail: status.last_save_error.clone().unwrap_or_default(),
            })
        } else {
            None
        }
    }
}

fn saved(status: &EngineStatus) -> Show {
    let (length, source) = status.last_clip.as_ref().map_or_else(
        || (status.replay_duration_seconds, ""),
        |clip| (clip.duration_seconds.round() as u32, clip.source.as_str()),
    );
    let detail = match source {
        "hotkey" => "Con el atajo",
        "tray" => "Desde la bandeja",
        "ui" => "Desde la app",
        _ => "",
    };
    Show {
        kind: "ok",
        title: format!("✓ Clip guardado · {}", fmt_length(length)),
        detail: detail.to_string(),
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
        if !crate::sounds::play_result(ok, &show.detail, prefs.sound_volume) {
            play_sound(ok);
        }
    }
    if prefs.overlay {
        display(app, show);
    }
}

fn display(app: &AppHandle, show: Show) {
    let Some(window) = app.get_webview_window(LABEL) else {
        return;
    };
    let id = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    let _ = app.emit_to(LABEL, "overlay-show", &show);
    if let Ok(Some(monitor)) = window.primary_monitor() {
        let scale = monitor.scale_factor();
        let (origin, size) = (monitor.position(), monitor.size());
        let width = (WIDTH * scale) as u32;
        let _ = window.set_size(PhysicalSize::new(width, (HEIGHT * scale) as u32));
        let x = origin.x + size.width as i32 - width as i32 - (MARGIN * scale) as i32;
        let _ = window.set_position(PhysicalPosition::new(x, origin.y + (MARGIN * scale) as i32));
    }
    let _ = window.set_always_on_top(true);
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        use windows::Win32::UI::WindowsAndMessaging::{SW_SHOWNOACTIVATE, ShowWindow};
        // SAFETY: hwnd belongs to our live window; SW_SHOWNOACTIVATE never takes focus.
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    }
    #[cfg(not(windows))]
    let _ = window.show();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(SHOW_FOR).await;
        if GENERATION.load(Ordering::Relaxed) == id {
            // Shown via raw ShowWindow, so tao thinks it is already hidden and
            // window.hide() would be a no-op: hide the same raw way.
            #[cfg(windows)]
            if let Ok(hwnd) = window.hwnd() {
                use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
                // SAFETY: hwnd belongs to our live window.
                let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
            }
            #[cfg(not(windows))]
            let _ = window.hide();
        }
    });
}

fn play_sound(ok: bool) {
    #[cfg(windows)]
    {
        use windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC};
        use windows::core::w;
        let alias = if ok {
            w!("SystemAsterisk")
        } else {
            w!("SystemExclamation")
        };
        // SAFETY: alias is a static NUL-terminated string; SND_ASYNC returns at once.
        let _ = unsafe { PlaySoundW(alias, None, SND_ALIAS | SND_ASYNC) };
    }
    #[cfg(not(windows))]
    let _ = ok;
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
        assert_eq!(show.title, "✓ Clip guardado · 2 min");
        assert_eq!(show.detail, "Con el atajo");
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
