//! IPC server loop: accepts Named Pipe connections and dispatches requests to
//! the [`EngineService`].

use std::sync::Arc;
use std::time::Duration;

use clipcore_ipc::transport::{Connection, PipeServer, TransportError};
use clipcore_ipc::{IpcMessage, MessageType};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::Mutex;
use tracing::{error, info, warn};

use crate::service::EngineService;

/// Handle a single request and build its response.
pub async fn handle_message(service: &mut EngineService, request: IpcMessage) -> IpcMessage {
    let sequence_id = request.sequence_id;

    let response_type = match request.message_type {
        MessageType::GetEngineStatus => MessageType::EngineStatusResponse(service.status()),

        MessageType::StartReplay => match service.start_replay() {
            Ok(()) => MessageType::EngineStatusResponse(service.status()),
            Err(err) => MessageType::ErrorResponse {
                message: err.to_string(),
            },
        },

        MessageType::StopCapture => match service.stop_capture() {
            Ok(()) => MessageType::EngineStatusResponse(service.status()),
            Err(err) => MessageType::ErrorResponse {
                message: err.to_string(),
            },
        },

        MessageType::SaveReplay {
            name,
            duration_seconds,
        } => match service.save_replay(&name, duration_seconds).await {
            Ok(saved) => MessageType::ReplaySaved {
                clip_id: saved.id,
                path: saved.path.to_string_lossy().into_owned(),
            },
            Err(err) => MessageType::ErrorResponse {
                message: err.to_string(),
            },
        },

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

        MessageType::Reconfigure { fps, bitrate_kbps } => {
            match service.reconfigure(fps, bitrate_kbps) {
                Ok(()) => {
                    service.persist_config();
                    MessageType::EngineStatusResponse(service.status())
                }
                Err(err) => MessageType::ErrorResponse {
                    message: err.to_string(),
                },
            }
        }

        // Response variants are not valid requests.
        other => MessageType::ErrorResponse {
            message: format!("unsupported request: {other:?}"),
        },
    };

    IpcMessage::response(sequence_id, response_type, String::new())
}

async fn serve_connection(
    mut connection: Connection<NamedPipeServer>,
    service: Arc<Mutex<EngineService>>,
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

        let response = {
            let mut guard = service.lock().await;
            handle_message(&mut guard, request).await
        };

        if let Err(err) = connection.send(&response).await {
            warn!("failed to write IPC response: {err}");
            break;
        }
    }
}

/// Run the Named Pipe server until the process is stopped.
pub async fn run_server(
    pipe_name: &str,
    service: Arc<Mutex<EngineService>>,
) -> Result<(), TransportError> {
    let mut server = PipeServer::new(pipe_name);
    info!(pipe = pipe_name, "IPC server listening");

    let mut first_accept = true;
    loop {
        match server.accept().await {
            Ok(connection) => {
                first_accept = false;
                let service = Arc::clone(&service);
                tokio::spawn(serve_connection(connection, service));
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
