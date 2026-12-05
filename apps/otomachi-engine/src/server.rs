//! IPC server loop: accepts Named Pipe connections and dispatches requests to
//! the [`EngineService`].

use std::sync::Arc;
use std::time::Duration;

use otomachi_common::OtomachiError;
use otomachi_ipc::transport::{Connection, PipeServer, TransportError};
use otomachi_ipc::{IpcMessage, MessageType};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::{Mutex, Notify, OwnedSemaphorePermit, Semaphore};
use tracing::{error, info, warn};

use crate::pipeline::spawn_recovery;
use crate::service::EngineService;

/// The dashboard has two parallel previews, a status poll and occasional actions.
/// Leave room for reports and tools without a task for every abandoned pipe.
const LIVE_CONNECTIONS: usize = 16;
const PIPE_IO_TIMEOUT: Duration = Duration::from_secs(15);

/// Handle a single request and build its response.
pub async fn handle_message(service: &mut EngineService, request: IpcMessage) -> IpcMessage {
    let sequence_id = request.sequence_id;

    let response_type = match request.message_type {
        MessageType::GetEngineStatus => MessageType::EngineStatusResponse(service.status()),

        MessageType::StartReplay => match service.start_replay() {
            Ok(()) => {
                service.set_replay_enabled(true);
                service.persist_config();
                MessageType::EngineStatusResponse(service.status())
            }
            Err(err) => MessageType::ErrorResponse {
                message: err.to_string(),
            },
        },

        MessageType::StopCapture => match service.stop_capture() {
            Ok(()) => {
                service.set_replay_enabled(false);
                service.persist_config();
                MessageType::EngineStatusResponse(service.status())
            }
            Err(err) => MessageType::ErrorResponse {
                message: err.to_string(),
            },
        },

        MessageType::SaveReplay {
            name,
            duration_seconds,
            source,
        } => match service
            .save_replay_from(&name, duration_seconds, &source)
            .await
        {
            Ok(saved) => MessageType::ReplaySaved {
                clip_id: saved.id,
                path: saved.path.to_string_lossy().into_owned(),
            },
            Err(err) => MessageType::ErrorResponse {
                message: err.to_string(),
            },
        },

        // The caller (`serve_connection`) triggers the shutdown after the reply is sent.
        MessageType::ShutdownEngine => MessageType::EngineStatusResponse(service.status()),

        MessageType::GetSources => MessageType::SourcesResponse(service.sources()),

        MessageType::GetConfig => MessageType::ConfigResponse(service.ipc_config()),

        MessageType::SetSource { source_id } => match service.set_source(&source_id) {
            Ok(()) => {
                service.persist_config();
                MessageType::EngineStatusResponse(service.status())
            }
            Err(err) => MessageType::ErrorResponse {
                message: err.to_string(),
            },
        },

        MessageType::GetActiveSource => {
            let active = service.active_source();
            MessageType::ActiveSourceResponse {
                source_id: active.source_id,
                width: active.width,
                height: active.height,
            }
        }

        MessageType::GetEncoders => MessageType::EncodersResponse(service.encoders()),

        MessageType::GetAudioDevices => MessageType::AudioDevicesResponse(service.audio_devices()),

        MessageType::UpdateSettings(patch) => match service.update_settings(&patch) {
            Ok(()) => {
                service.persist_config();
                MessageType::EngineStatusResponse(service.status())
            }
            Err(err) => MessageType::ErrorResponse {
                message: settings_error_message(&err),
            },
        },

        MessageType::Reconfigure {
            fps,
            bitrate_kbps,
            codec,
        } => match service.reconfigure(fps, bitrate_kbps, codec.as_deref()) {
            Ok(()) => {
                service.persist_config();
                MessageType::EngineStatusResponse(service.status())
            }
            Err(err) => MessageType::ErrorResponse {
                message: err.to_string(),
            },
        },

        // Response variants are not valid requests.
        other => MessageType::ErrorResponse {
            message: format!("unsupported request: {other:?}"),
        },
    };

    IpcMessage::response(sequence_id, response_type, String::new())
}

/// User-facing text of a rejected settings change: the field error without the
/// "configuration error:" prefix (the UI shows it as is).
fn settings_error_message(err: &OtomachiError) -> String {
    match err {
        OtomachiError::Config(config_err) => config_err.to_string(),
        other => other.to_string(),
    }
}

/// Answers `request`. A preview captures outside the service lock; everything
/// else runs under it.
async fn respond(service: &Arc<Mutex<EngineService>>, request: IpcMessage) -> IpcMessage {
    if let MessageType::SaveReplay {
        name,
        duration_seconds,
        source,
    } = &request.message_type
    {
        let message = match EngineService::save_shared(
            service,
            name,
            Some(*duration_seconds),
            source,
        )
        .await
        {
            Ok(saved) => MessageType::ReplaySaved {
                clip_id: saved.id,
                path: saved.path.to_string_lossy().into_owned(),
            },
            Err(err) => MessageType::ErrorResponse {
                message: err.to_string(),
            },
        };
        return IpcMessage::response(request.sequence_id, message, String::new());
    }
    if request.message_type == MessageType::ShutdownEngine {
        EngineService::close_saves(service).await;
    }
    if let MessageType::GetSourcePreview { source_id } = &request.message_type {
        let jpeg_base64 = crate::previews::preview(service, source_id).await;
        let response = MessageType::SourcePreviewResponse {
            source_id: source_id.clone(),
            jpeg_base64,
        };
        return IpcMessage::response(request.sequence_id, response, String::new());
    }
    let mut guard = service.lock().await;
    let response = handle_message(&mut guard, request).await;
    if let Some(retry) = guard.take_pending_retry() {
        spawn_recovery(Arc::clone(service), retry);
    }
    response
}

async fn serve_connection(
    mut connection: Connection<NamedPipeServer>,
    service: Arc<Mutex<EngineService>>,
    shutdown: Arc<Notify>,
    _slot: OwnedSemaphorePermit,
) {
    loop {
        let Some(request) = receive_request(&mut connection).await else {
            break;
        };

        let is_shutdown = request.message_type == MessageType::ShutdownEngine;
        let response = respond(&service, request).await;

        let sent = tokio::time::timeout(PIPE_IO_TIMEOUT, connection.send(&response)).await;
        if is_shutdown {
            info!("shutdown requested over IPC");
            // `notify_one` keeps a permit, so the wake-up is not lost if main is not waiting yet.
            shutdown.notify_one();
            break;
        }
        if !matches!(sent, Ok(Ok(()))) {
            tracing::debug!(?sent, "IPC response could not be sent");
            break;
        }
    }
}

async fn receive_request(connection: &mut Connection<NamedPipeServer>) -> Option<IpcMessage> {
    match tokio::time::timeout(PIPE_IO_TIMEOUT, connection.recv()).await {
        Ok(Ok(message)) => Some(message),
        Ok(Err(err)) if !err.is_disconnect() => {
            warn!("failed to read IPC request: {err}");
            None
        }
        _ => None,
    }
}

/// Run the Named Pipe server until the process is stopped. A `ShutdownEngine`
/// request wakes `shutdown` after its reply has been flushed.
pub async fn run_server(
    pipe_name: &str,
    service: Arc<Mutex<EngineService>>,
    shutdown: Arc<Notify>,
) -> Result<(), TransportError> {
    let mut server = PipeServer::new(pipe_name);
    let slots = Arc::new(Semaphore::new(LIVE_CONNECTIONS));
    info!(pipe = pipe_name, "IPC server listening");

    let mut first_accept = true;
    loop {
        let Ok(slot) = Arc::clone(&slots).acquire_owned().await else {
            break;
        };
        match server.accept().await {
            Ok(connection) => {
                first_accept = false;
                let service = Arc::clone(&service);
                tokio::spawn(serve_connection(
                    connection,
                    service,
                    Arc::clone(&shutdown),
                    slot,
                ));
            }
            Err(err) if first_accept => {
                error!("failed to create IPC pipe: {err}");
                return Err(err);
            }
            Err(err) => {
                warn!("IPC accept failed (will retry): {err}");
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    }
    Ok(())
}
