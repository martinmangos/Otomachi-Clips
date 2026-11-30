//! IPC server loop: accepts Named Pipe connections and dispatches requests to
//! the [`EngineService`].

use std::sync::Arc;
use std::time::Duration;

use otomachi_common::OtomachiError;
use otomachi_ipc::transport::{Connection, PipeServer, TransportError};
use otomachi_ipc::{IpcMessage, MessageType};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::{Mutex, Notify};
use tracing::{error, info, warn};

use crate::service::{EngineService, SavedClip, save_shared};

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
        } => save_response(
            service
                .save_replay_from(&name, duration_seconds, &source)
                .await,
        ),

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

fn save_response(result: Result<SavedClip, OtomachiError>) -> MessageType {
    match result {
        Ok(saved) => MessageType::ReplaySaved {
            clip_id: saved.id,
            path: saved.path.to_string_lossy().into_owned(),
        },
        Err(err) => MessageType::ErrorResponse {
            message: err.to_string(),
        },
    }
}

/// User-facing text of a rejected settings change: the field error without the
/// "configuration error:" prefix (the UI shows it as is).
fn settings_error_message(err: &OtomachiError) -> String {
    match err {
        OtomachiError::Config(config_err) => config_err.to_string(),
        other => other.to_string(),
    }
}

async fn serve_connection(
    mut connection: Connection<NamedPipeServer>,
    service: Arc<Mutex<EngineService>>,
    shutdown: Arc<Notify>,
) {
    loop {
        let request = match connection.recv().await {
            Ok(message) => message,
            Err(err) if err.is_disconnect() => break,
            Err(err) => {
                warn!("failed to read IPC request: {err}");
                break;
            }
        };

        let is_shutdown = request.message_type == MessageType::ShutdownEngine;
        let response = if let MessageType::SaveReplay {
            name,
            duration_seconds,
            source,
        } = &request.message_type
        {
            // Writes without the service lock so capture keeps appending.
            let result = save_shared(&service, name, *duration_seconds, source).await;
            IpcMessage::response(request.sequence_id, save_response(result), String::new())
        } else {
            let mut guard = service.lock().await;
            handle_message(&mut guard, request).await
        };

        if let Err(err) = connection.send(&response).await {
            warn!("failed to write IPC response: {err}");
            if !is_shutdown {
                break;
            }
        }
        if is_shutdown {
            info!("shutdown requested over IPC");
            // `notify_one` keeps a permit, so the wake-up is not lost if main is not waiting yet.
            shutdown.notify_one();
            break;
        }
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
    info!(pipe = pipe_name, "IPC server listening");

    let mut first_accept = true;
    loop {
        match server.accept().await {
            Ok(connection) => {
                first_accept = false;
                let service = Arc::clone(&service);
                tokio::spawn(serve_connection(connection, service, Arc::clone(&shutdown)));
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
}
