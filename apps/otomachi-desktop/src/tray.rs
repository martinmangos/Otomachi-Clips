//! Bandeja del sistema: acceso rápido al motor sin abrir el dashboard.
//!
//! Los elementos "Guardar clip" y "Iniciar/Detener replay" hablan con el motor
//! por el mismo pipe que la UI. Un sondeo cada 500 ms mantiene el texto y el
//! estado de los elementos y dispara el aviso de clip guardado; los errores se registran y nunca
//! provocan un panic.

use std::time::Duration;

use otomachi_ipc::{
    IpcMessage, MessageType, get_config_request, get_engine_status_request,
    save_replay_request_from, shutdown_engine_request, stop_capture_request,
};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

use crate::{AppState, call, next_sequence, overlay};

const POLL_INTERVAL: Duration = Duration::from_millis(500);

pub fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn pipe_name(app: &AppHandle) -> String {
    app.state::<AppState>().pipe_name.clone()
}

/// Same as the dashboard's save: the configured replay duration.
async fn save_clip(pipe: &str) -> Result<(), String> {
    let MessageType::ConfigResponse(config) =
        call(pipe, get_config_request(next_sequence())).await?
    else {
        return Err("unexpected engine response to GetConfig".to_string());
    };
    let message = save_replay_request_from(
        next_sequence(),
        "tray".to_string(),
        config.replay_duration_seconds,
        "tray",
    );
    call(pipe, message).await.map(|_| ())
}

/// Starts the replay when idle, stops it when capturing (decided from the live status).
async fn toggle_replay(pipe: &str) -> Result<(), String> {
    let MessageType::EngineStatusResponse(status) =
        call(pipe, get_engine_status_request(next_sequence())).await?
    else {
        return Err("unexpected engine response to GetEngineStatus".to_string());
    };
    let message = if status.is_recording {
        stop_capture_request(next_sequence())
    } else {
        IpcMessage::request(next_sequence(), MessageType::StartReplay)
    };
    call(pipe, message).await.map(|_| ())
}

fn report(action: &str, result: Result<(), String>) {
    if let Err(err) = result {
        tracing::warn!(action, %err, "tray action failed");
    }
}

pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Abrir OtomachiClips", true, None::<&str>)?;
    let save = MenuItem::with_id(app, "save", "Guardar clip", false, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "Iniciar replay", false, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Salir (el motor sigue)", true, None::<&str>)?;
    let stop = MenuItem::with_id(app, "stop", "Detener motor y salir", false, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &open,
            &save,
            &toggle,
            &PredefinedMenuItem::separator(app)?,
            &quit,
            &stop,
        ],
    )?;

    let mut tray = TrayIconBuilder::new()
        .tooltip("OtomachiClips")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            let app = app.clone();
            match event.id.as_ref() {
                "open" => show_main_window(&app),
                "quit" => app.exit(0),
                "save" => {
                    tauri::async_runtime::spawn(async move {
                        report("save", save_clip(&pipe_name(&app)).await);
                    });
                }
                "toggle" => {
                    tauri::async_runtime::spawn(async move {
                        report("toggle", toggle_replay(&pipe_name(&app)).await);
                    });
                }
                "stop" => {
                    tauri::async_runtime::spawn(async move {
                        let result =
                            call(&pipe_name(&app), shutdown_engine_request(next_sequence()))
                                .await
                                .map(|_| ());
                        report("shutdown engine", result);
                        app.exit(0);
                    });
                }
                _ => {}
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;

    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(POLL_INTERVAL);
        let mut tracker = overlay::Tracker::default();
        loop {
            interval.tick().await;
            let status = call(&pipe_name(&app), get_engine_status_request(next_sequence())).await;
            match &status {
                Ok(MessageType::EngineStatusResponse(status)) => {
                    if let Some(show) = tracker.observe(status) {
                        let saved = show.kind == "ok";
                        overlay::notify(&app, show);
                        if saved {
                            start_auto_upload(&app, status);
                        }
                    }
                }
                _ => tracker.reset(),
            }
            refresh(&save, &toggle, &stop, status);
        }
    });
    Ok(())
}

/// `upload_auto`: uploads the clip that was just saved.
fn start_auto_upload(app: &AppHandle, status: &otomachi_ipc::EngineStatus) {
    let state = app.state::<AppState>();
    let prefs = crate::prefs::load(&crate::prefs::path_for(&state.config_path));
    let Some(clip) = status
        .last_clip
        .as_ref()
        .filter(|_| prefs.upload_auto && prefs.upload_configured())
    else {
        return;
    };
    let mut path = std::path::PathBuf::from(&clip.path);
    if path.is_relative()
        && let Some(dir) = state.db_path.parent()
    {
        path = dir.join(path);
    }
    tauri::async_runtime::spawn(crate::upload::auto_upload(app.clone(), path, prefs));
}

/// Engine offline or an unexpected reply: the engine items are disabled.
fn refresh(
    save: &MenuItem<Wry>,
    toggle: &MenuItem<Wry>,
    stop: &MenuItem<Wry>,
    status: Result<MessageType, String>,
) {
    let (online, recording) = match status {
        Ok(MessageType::EngineStatusResponse(status)) => (true, status.is_recording),
        _ => (false, false),
    };
    let _ = save.set_enabled(online && recording);
    let _ = toggle.set_enabled(online);
    let _ = toggle.set_text(if recording {
        "Detener replay"
    } else {
        "Iniciar replay"
    });
    let _ = stop.set_enabled(online);
}
