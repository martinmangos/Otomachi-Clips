//! ClipCore desktop dashboard (Tauri 2).
//!
//! The UI is plain HTML/CSS/JS served from `ui/`. All engine operations go
//! through the Named Pipe transport in `clipcore-ipc`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use clipcore_common::ClipMetadata;
use clipcore_ipc::{
    CaptureSourceInfo, EngineStatus, IpcMessage, MessageType, get_active_source_request,
    get_config_request, get_engine_status_request, get_sources_request, reconfigure_request,
    save_replay_request, set_source_request, stop_capture_request,
};
use clipcore_storage::{StorageManager, default_clip_dir, default_config_path, default_db_path};
use serde::Serialize;
use tauri::State;

static NEXT_SEQUENCE: AtomicU64 = AtomicU64::new(1);

fn next_sequence() -> u64 {
    NEXT_SEQUENCE.fetch_add(1, Ordering::Relaxed)
}

struct AppState {
    pipe_name: String,
    db_path: PathBuf,
    config_path: PathBuf,
}

#[derive(Debug, Serialize)]
struct SavedClipDto {
    clip_id: String,
    path: String,
}

#[derive(Debug, Serialize)]
struct EngineConnectionInfo {
    pipe_name: String,
    database: String,
    /// Engine config file, shown in Settings. Computed locally with the same
    /// default as the engine; if the engine runs with `--config`, set
    /// `CLIPCORE_CONFIG` to the same path for the dashboard.
    config_path: String,
}

#[derive(Debug, Serialize)]
struct ActiveSourceDto {
    source_id: String,
    width: u32,
    height: u32,
}

#[cfg(windows)]
async fn call(pipe_name: &str, message: IpcMessage) -> Result<MessageType, String> {
    let response = clipcore_ipc::transport::one_shot(pipe_name, &message)
        .await
        .map_err(|err| err.to_string())?;

    match response.message_type {
        MessageType::ErrorResponse { message } => Err(message),
        other => Ok(other),
    }
}

#[cfg(not(windows))]
async fn call(_pipe_name: &str, _message: IpcMessage) -> Result<MessageType, String> {
    Err("Named Pipe transport is only available on Windows".to_string())
}

fn expect_status(message_type: MessageType) -> Result<EngineStatus, String> {
    match message_type {
        MessageType::EngineStatusResponse(status) => Ok(status),
        other => Err(format!("unexpected engine response: {other:?}")),
    }
}

#[tauri::command]
async fn engine_status(state: State<'_, AppState>) -> Result<EngineStatus, String> {
    let message = get_engine_status_request(next_sequence());
    expect_status(call(&state.pipe_name, message).await?)
}

#[tauri::command]
async fn start_replay(state: State<'_, AppState>) -> Result<EngineStatus, String> {
    let message = IpcMessage::request(next_sequence(), MessageType::StartReplay);
    expect_status(call(&state.pipe_name, message).await?)
}

#[tauri::command]
async fn stop_capture(state: State<'_, AppState>) -> Result<EngineStatus, String> {
    let message = stop_capture_request(next_sequence());
    expect_status(call(&state.pipe_name, message).await?)
}

#[tauri::command]
async fn save_replay(
    state: State<'_, AppState>,
    name: String,
    duration_seconds: u32,
) -> Result<SavedClipDto, String> {
    let message = save_replay_request(next_sequence(), name, duration_seconds);
    match call(&state.pipe_name, message).await? {
        MessageType::ReplaySaved { clip_id, path } => Ok(SavedClipDto { clip_id, path }),
        other => Err(format!("unexpected engine response: {other:?}")),
    }
}

#[tauri::command]
async fn get_config(state: State<'_, AppState>) -> Result<clipcore_ipc::EngineConfig, String> {
    let message = get_config_request(next_sequence());
    match call(&state.pipe_name, message).await? {
        MessageType::ConfigResponse(config) => Ok(config),
        other => Err(format!("unexpected engine response: {other:?}")),
    }
}

#[tauri::command]
async fn get_sources(state: State<'_, AppState>) -> Result<Vec<CaptureSourceInfo>, String> {
    let message = get_sources_request(next_sequence());
    match call(&state.pipe_name, message).await? {
        MessageType::SourcesResponse(sources) => Ok(sources),
        other => Err(format!("unexpected engine response: {other:?}")),
    }
}

#[tauri::command]
async fn reconfigure(
    state: State<'_, AppState>,
    fps: u32,
    bitrate_kbps: u32,
) -> Result<EngineStatus, String> {
    let message = reconfigure_request(next_sequence(), fps, bitrate_kbps);
    expect_status(call(&state.pipe_name, message).await?)
}

/// Switches the capture source. The engine restarts its pipeline and answers
/// with the engine status (or an error, keeping the previous source).
#[tauri::command]
async fn set_source(state: State<'_, AppState>, source_id: String) -> Result<EngineStatus, String> {
    let message = set_source_request(next_sequence(), source_id);
    expect_status(call(&state.pipe_name, message).await?)
}

#[tauri::command]
async fn get_active_source(state: State<'_, AppState>) -> Result<ActiveSourceDto, String> {
    let message = get_active_source_request(next_sequence());
    match call(&state.pipe_name, message).await? {
        MessageType::ActiveSourceResponse {
            source_id,
            width,
            height,
        } => Ok(ActiveSourceDto {
            source_id,
            width,
            height,
        }),
        other => Err(format!("unexpected engine response: {other:?}")),
    }
}

/// Opens the clip folder reported by the engine (or the default folder when
/// the engine is offline).
#[tauri::command]
async fn open_clips_dir(state: State<'_, AppState>) -> Result<(), String> {
    let dir = match call(&state.pipe_name, get_config_request(next_sequence())).await {
        Ok(MessageType::ConfigResponse(config)) => PathBuf::from(config.output_path),
        _ => default_clip_dir(),
    };
    open_folder(&dir)
}

#[cfg(windows)]
fn open_folder(dir: &Path) -> Result<(), String> {
    std::process::Command::new("explorer")
        .arg(dir)
        .spawn()
        .map_err(|err| err.to_string())?;
    Ok(())
}

#[cfg(not(windows))]
fn open_folder(dir: &Path) -> Result<(), String> {
    let _ = dir;
    Err("open_clips_dir is only available on Windows".to_string())
}

#[tauri::command]
async fn list_clips(state: State<'_, AppState>) -> Result<Vec<ClipMetadata>, String> {
    let db_path = state.db_path.to_string_lossy().into_owned();
    let storage = StorageManager::new(&db_path).map_err(|err| err.to_string())?;
    storage.list_clips().await.map_err(|err| err.to_string())
}

#[tauri::command]
fn connection_info(state: State<'_, AppState>) -> EngineConnectionInfo {
    EngineConnectionInfo {
        pipe_name: state.pipe_name.clone(),
        database: state.db_path.to_string_lossy().into_owned(),
        config_path: state.config_path.to_string_lossy().into_owned(),
    }
}

#[tauri::command]
fn reveal_clip(path: String) -> Result<(), String> {
    #[cfg(windows)]
    {
        std::process::Command::new("explorer")
            .arg(format!("/select,{path}"))
            .spawn()
            .map_err(|err| err.to_string())?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("reveal_clip is only available on Windows".to_string())
    }
}

fn default_pipe_name() -> String {
    #[cfg(windows)]
    {
        clipcore_ipc::transport::DEFAULT_PIPE_NAME.to_string()
    }
    #[cfg(not(windows))]
    {
        r"\\.\pipe\clipcore-engine".to_string()
    }
}

fn main() {
    let pipe_name = std::env::var("CLIPCORE_PIPE").unwrap_or_else(|_| default_pipe_name());
    let db_path = std::env::var("CLIPCORE_DB")
        .map(PathBuf::from)
        .unwrap_or_else(|_| default_db_path());
    let config_path = std::env::var("CLIPCORE_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|_| default_config_path());

    tauri::Builder::default()
        .manage(AppState {
            pipe_name,
            db_path,
            config_path,
        })
        .invoke_handler(tauri::generate_handler![
            engine_status,
            start_replay,
            stop_capture,
            save_replay,
            get_config,
            get_sources,
            reconfigure,
            set_source,
            get_active_source,
            open_clips_dir,
            list_clips,
            connection_info,
            reveal_clip,
        ])
        .run(tauri::generate_context!())
        .expect("error while running ClipCore desktop");
}
