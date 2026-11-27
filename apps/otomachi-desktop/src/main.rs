//! OtomachiClips desktop dashboard (Tauri 2).
//!
//! The UI is plain HTML/CSS/JS served from `ui/`. All engine operations go
//! through the Named Pipe transport in `otomachi-ipc`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod engine_launcher;
mod overlay;
mod picker;
mod prefs;
mod sounds;
mod tray;
mod upload;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use otomachi_common::ClipMetadata;
use otomachi_ipc::{
    AudioDeviceEntry, CaptureSourceInfo, EncoderEntry, EngineStatus, IpcMessage, MessageType,
    SettingsPatch, get_active_source_request, get_audio_devices_request, get_config_request,
    get_encoders_request, get_engine_status_request, get_sources_request, save_replay_request_from,
    set_source_request, shutdown_engine_request, stop_capture_request, update_settings_request,
};
use otomachi_storage::{StorageManager, default_clip_dir, default_config_path, default_db_path};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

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
    /// `OTOMACHI_CONFIG` to the same path for the dashboard.
    config_path: String,
}

#[derive(Debug, Serialize)]
struct ActiveSourceDto {
    source_id: String,
    width: u32,
    height: u32,
}

#[derive(Debug, Serialize)]
struct DeleteClipDto {
    /// Clip files removed from disk (the metadata row is always removed).
    removed_files: usize,
    /// Names of files outside the clip folder that were left untouched.
    skipped_files: Vec<String>,
}

#[derive(Debug, Serialize)]
struct ClipFileInfoDto {
    size_bytes: u64,
    /// `"h264"`, `"hevc"`, `"av1"` or `"unknown"` (read from the MP4 sample entry).
    codec: &'static str,
}

#[cfg(windows)]
async fn call(pipe_name: &str, message: IpcMessage) -> Result<MessageType, String> {
    let response = otomachi_ipc::transport::one_shot(pipe_name, &message)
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

/// Asks the engine process to stop. The dashboard then shows "offline".
#[tauri::command]
async fn shutdown_engine(state: State<'_, AppState>) -> Result<(), String> {
    let message = shutdown_engine_request(next_sequence());
    expect_status(call(&state.pipe_name, message).await?).map(|_| ())
}

#[tauri::command]
async fn save_replay(
    state: State<'_, AppState>,
    name: String,
    duration_seconds: u32,
) -> Result<SavedClipDto, String> {
    let message = save_replay_request_from(next_sequence(), name, duration_seconds, "ui");
    match call(&state.pipe_name, message).await? {
        MessageType::ReplaySaved { clip_id, path } => Ok(SavedClipDto { clip_id, path }),
        other => Err(format!("unexpected engine response: {other:?}")),
    }
}

#[tauri::command]
async fn get_config(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<otomachi_ipc::EngineConfig, String> {
    let message = get_config_request(next_sequence());
    match call(&state.pipe_name, message).await? {
        MessageType::ConfigResponse(config) => {
            allow_clip_dir(&app, &config.output_path);
            Ok(config)
        }
        other => Err(format!("unexpected engine response: {other:?}")),
    }
}

/// Lets the asset protocol (player) read clips from the configured folder.
fn allow_clip_dir(app: &AppHandle, dir: &str) {
    let dir = Path::new(dir);
    if dir.is_absolute() {
        let _ = app.asset_protocol_scope().allow_directory(dir, true);
    }
}

/// Applies any subset of settings; the engine validates and answers with its status.
#[tauri::command]
async fn update_settings(
    state: State<'_, AppState>,
    patch: SettingsPatch,
) -> Result<EngineStatus, String> {
    let message = update_settings_request(next_sequence(), patch);
    expect_status(call(&state.pipe_name, message).await?)
}

#[tauri::command]
async fn get_audio_devices(state: State<'_, AppState>) -> Result<Vec<AudioDeviceEntry>, String> {
    let message = get_audio_devices_request(next_sequence());
    match call(&state.pipe_name, message).await? {
        MessageType::AudioDevicesResponse(list) => Ok(list),
        other => Err(format!("unexpected engine response: {other:?}")),
    }
}

/// Native folder picker. `None` when the user cancels.
#[tauri::command]
async fn pick_folder(window: tauri::WebviewWindow) -> Result<Option<String>, String> {
    let owner = picker::owner_handle(&window);
    tauri::async_runtime::spawn_blocking(move || picker::pick_folder(owner))
        .await
        .map_err(|err| err.to_string())?
}

#[derive(Serialize)]
struct UiPrefsDto {
    #[serde(flatten)]
    prefs: prefs::UiPrefs,
    /// The key itself never leaves Rust; the UI only learns whether one is stored.
    upload_key_set: bool,
}

#[tauri::command]
fn get_ui_prefs(state: State<'_, AppState>) -> UiPrefsDto {
    let prefs = prefs::load(&prefs::path_for(&state.config_path));
    UiPrefsDto {
        upload_key_set: !prefs.upload_api_key.is_empty(),
        prefs,
    }
}

/// Saves the "Subida" card. An empty `api_key` keeps the stored one.
#[tauri::command]
fn set_upload_prefs(
    state: State<'_, AppState>,
    host: String,
    api_key: String,
    auto: bool,
) -> Result<(), String> {
    let path = prefs::path_for(&state.config_path);
    let mut prefs = prefs::load(&path);
    prefs.upload_host = host.trim().trim_end_matches('/').to_string();
    if !api_key.trim().is_empty() {
        prefs.upload_api_key = api_key.trim().to_string();
    }
    prefs.upload_auto = auto;
    prefs::save(&path, &prefs)
}

/// "Probar conexión": empty `api_key` tests the stored key.
#[tauri::command]
async fn test_upload(
    state: State<'_, AppState>,
    host: String,
    api_key: String,
) -> Result<String, String> {
    let key = if api_key.trim().is_empty() {
        prefs::load(&prefs::path_for(&state.config_path)).upload_api_key
    } else {
        api_key.trim().to_string()
    };
    upload::test_connection(&host, &key).await
}

/// Uploads a library clip (or returns its existing link) and copies the link.
#[tauri::command]
async fn upload_clip(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<upload::UploadInfo, String> {
    let prefs = prefs::load(&prefs::path_for(&state.config_path));
    if !prefs.upload_configured() {
        return Err("Configura el host y la clave en Ajustes > Subida.".to_string());
    }
    let (_, path) = clip_path(&app, &state, &id).await?;
    let info = match upload::read_sidecar(&path) {
        Some(info) => info,
        None => upload::upload(&prefs.upload_host, &prefs.upload_api_key, &path, |_| {}).await?,
    };
    let _ = upload::copy_to_clipboard(&info.url);
    Ok(info)
}

/// Clip id -> link, for the clips that have an upload sidecar.
#[tauri::command]
async fn list_uploads(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<std::collections::HashMap<String, String>, String> {
    if !state.db_path.exists() {
        return Ok(std::collections::HashMap::new());
    }
    let storage = open_storage(&app, &state).await?;
    let clips = storage.list_clips().await.map_err(|err| err.to_string())?;
    Ok(clips
        .into_iter()
        .filter_map(|clip| {
            let path = storage.resolve_clip_file(&clip.file_path).ok()?;
            Some((clip.id, upload::read_sidecar(&path)?.url))
        })
        .collect())
}

#[tauri::command]
fn copy_text(text: String) -> Result<(), String> {
    upload::copy_to_clipboard(&text)
}

/// Resolved on-disk path of a library clip (only inside the clip folders).
async fn clip_path(
    app: &AppHandle,
    state: &AppState,
    id: &str,
) -> Result<(StorageManager, PathBuf), String> {
    let storage = open_storage(app, state).await?;
    let clip = storage
        .get_clip(id)
        .await
        .map_err(|err| err.to_string())?
        .ok_or_else(|| format!("Clip not found: {id}"))?;
    let path = storage
        .resolve_clip_file(&clip.file_path)
        .map_err(|err| err.to_string())?;
    Ok((storage, path))
}

#[tauri::command]
fn set_ui_prefs(
    state: State<'_, AppState>,
    overlay: bool,
    sound: bool,
    sound_volume: u8,
) -> Result<(), String> {
    let path = prefs::path_for(&state.config_path);
    let mut prefs = prefs::load(&path);
    prefs.overlay = overlay;
    prefs.sound = sound;
    prefs.sound_volume = sound_volume.min(100);
    prefs::save(&path, &prefs)
}

/// "Probar" button: a random OK voice at the slider's volume.
#[tauri::command]
fn play_test_sound(volume: u8) -> bool {
    sounds::play_result(true, "", volume.min(100))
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
async fn get_encoders(state: State<'_, AppState>) -> Result<Vec<EncoderEntry>, String> {
    let message = get_encoders_request(next_sequence());
    match call(&state.pipe_name, message).await? {
        MessageType::EncodersResponse(list) => Ok(list),
        other => Err(format!("unexpected engine response: {other:?}")),
    }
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

/// Opens the library. When the engine answers, its configured clips folder is
/// added so clips saved outside the database folder can be played and deleted.
async fn open_storage(app: &AppHandle, state: &AppState) -> Result<StorageManager, String> {
    let db_path = state.db_path.to_string_lossy().into_owned();
    let mut storage = StorageManager::new(&db_path).map_err(|err| err.to_string())?;
    if let Ok(MessageType::ConfigResponse(config)) =
        call(&state.pipe_name, get_config_request(next_sequence())).await
    {
        storage.add_clip_dir(Path::new(&config.output_path));
        allow_clip_dir(app, &config.output_path);
    }
    Ok(storage)
}

#[tauri::command]
async fn list_clips(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<ClipMetadata>, String> {
    if !state.db_path.exists() {
        return Ok(Vec::new()); // never create an empty library just to list it
    }
    let storage = open_storage(&app, &state).await?;
    storage.list_clips().await.map_err(|err| err.to_string())
}

/// Deletes a clip completely: its metadata row and its `.mp4` / `.clip` /
/// `.h264` files. Files outside the clip folder are never removed.
#[tauri::command]
async fn delete_clip(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<DeleteClipDto, String> {
    let (storage, path) = clip_path(&app, &state, &id).await?;
    let report = storage
        .delete_clip_and_files(&id)
        .await
        .map_err(|err| err.to_string())?;
    upload::remove_sidecar(&path); // the remote file stays; only the local record goes
    let file_name = |path: &PathBuf| {
        path.file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned()
    };
    Ok(DeleteClipDto {
        removed_files: report.removed.len(),
        skipped_files: report.skipped_outside.iter().map(file_name).collect(),
    })
}

/// Size on disk of a clip's file. Only files inside the clip folder are read.
#[tauri::command]
async fn clip_file_info(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<ClipFileInfoDto, String> {
    let storage = open_storage(&app, &state).await?;
    let clip = storage
        .get_clip(&id)
        .await
        .map_err(|err| err.to_string())?
        .ok_or_else(|| format!("Clip not found: {id}"))?;
    let path = storage
        .resolve_clip_file(&clip.file_path)
        .map_err(|err| err.to_string())?;
    let metadata = std::fs::metadata(&path).map_err(|err| err.to_string())?;
    Ok(ClipFileInfoDto {
        size_bytes: metadata.len(),
        codec: sniff_codec(&path),
    })
}

/// How much of the file end is searched: the `moov` box (sample entries) is written last.
const MOOV_TAIL_BYTES: u64 = 4 << 20;

fn sniff_codec(path: &Path) -> &'static str {
    use std::io::{Read, Seek, SeekFrom};
    let read = || -> std::io::Result<Vec<u8>> {
        let mut file = std::fs::File::open(path)?;
        let len = file.metadata()?.len();
        file.seek(SeekFrom::Start(len.saturating_sub(MOOV_TAIL_BYTES)))?;
        let mut tail = Vec::new();
        file.read_to_end(&mut tail)?;
        Ok(tail)
    };
    read().map_or("unknown", |tail| codec_of_tail(&tail))
}

fn codec_of_tail(tail: &[u8]) -> &'static str {
    let has = |needle: &[u8]| tail.windows(4).any(|w| w == needle);
    if has(b"hvcC") {
        "hevc"
    } else if has(b"av1C") {
        "av1"
    } else if has(b"avcC") {
        "h264"
    } else {
        "unknown"
    }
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

#[tauri::command]
fn get_autostart() -> Result<bool, String> {
    autostart::is_autostart_enabled()
}

#[tauri::command]
fn set_autostart(enabled: bool) -> Result<bool, String> {
    autostart::set_autostart_enabled(enabled)?;
    autostart::is_autostart_enabled()
}

fn default_pipe_name() -> String {
    #[cfg(windows)]
    {
        otomachi_ipc::transport::DEFAULT_PIPE_NAME.to_string()
    }
    #[cfg(not(windows))]
    {
        r"\\.\pipe\otomachi-engine".to_string()
    }
}

fn main() {
    otomachi_storage::migrate_legacy_dirs();
    autostart::migrate_legacy_autostart();
    let pipe_name = std::env::var("OTOMACHI_PIPE").unwrap_or_else(|_| default_pipe_name());
    let db_path = std::env::var("OTOMACHI_DB")
        .map(PathBuf::from)
        .unwrap_or_else(|_| default_db_path());
    let config_path = std::env::var("OTOMACHI_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|_| default_config_path());

    // Clips live next to the database (the engine writes both to its output
    // directory). The asset protocol gets read access to that folder at startup,
    // on top of the static scope in tauri.conf.json.
    let clip_dir = db_path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(Path::to_path_buf);

    // The engine is started in the background so the window opens immediately.
    // It is intentionally not stopped when the dashboard closes (replay keeps running).
    let engine_pipe = pipe_name.clone();

    tauri::Builder::default()
        .manage(AppState {
            pipe_name,
            db_path,
            config_path,
        })
        .setup(move |app| {
            if let Some(dir) = &clip_dir {
                app.asset_protocol_scope().allow_directory(dir, true)?;
            }
            tauri::async_runtime::spawn(async move {
                engine_launcher::ensure_engine_running(&engine_pipe).await;
            });
            overlay::create(app.handle())?;
            tray::setup(app.handle())?;
            Ok(())
        })
        // Closing the window hides it; the app exits from the tray menu.
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            engine_status,
            start_replay,
            stop_capture,
            shutdown_engine,
            save_replay,
            get_config,
            get_sources,
            get_encoders,
            update_settings,
            get_audio_devices,
            pick_folder,
            get_ui_prefs,
            set_ui_prefs,
            set_upload_prefs,
            test_upload,
            upload_clip,
            list_uploads,
            copy_text,
            play_test_sound,
            set_source,
            get_active_source,
            open_clips_dir,
            list_clips,
            connection_info,
            reveal_clip,
            delete_clip,
            clip_file_info,
            get_autostart,
            set_autostart,
        ])
        .run(tauri::generate_context!())
        .expect("error while running OtomachiClips desktop");
}

#[cfg(test)]
mod tests {
    use super::codec_of_tail;

    #[test]
    fn codec_comes_from_the_sample_entry_config_box() {
        assert_eq!(codec_of_tail(b"..stsd..hvc1..hvcC.."), "hevc");
        assert_eq!(codec_of_tail(b"..stsd..av01..av1C.."), "av1");
        assert_eq!(codec_of_tail(b"..stsd..avc1..avcC.."), "h264");
        assert_eq!(codec_of_tail(b"nothing"), "unknown");
    }
}
