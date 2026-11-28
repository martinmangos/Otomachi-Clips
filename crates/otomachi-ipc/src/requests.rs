//! Builders of the requests a client sends.

use super::*;

/// Build a `StartReplay` request message.
pub fn start_replay_request(sequence_id: u64) -> IpcMessage {
    IpcMessage::request(sequence_id, MessageType::StartReplay)
}

/// Build a `SaveReplay` request message.
pub fn save_replay_request(sequence_id: u64, name: String, duration_seconds: u32) -> IpcMessage {
    save_replay_request_from(sequence_id, name, duration_seconds, "ui")
}

/// Build a `SaveReplay` request that says where the save came from (`"ui"`, `"tray"`).
pub fn save_replay_request_from(
    sequence_id: u64,
    name: String,
    duration_seconds: u32,
    source: &str,
) -> IpcMessage {
    IpcMessage {
        sequence_id,
        message_type: MessageType::SaveReplay {
            name,
            duration_seconds,
            source: source.to_string(),
        },
        payload: None,
    }
}

/// Build an `UpdateSettings` request message.
pub fn update_settings_request(sequence_id: u64, patch: SettingsPatch) -> IpcMessage {
    IpcMessage::request(sequence_id, MessageType::UpdateSettings(patch))
}

/// Build a `GetAudioDevices` request message.
pub fn get_audio_devices_request(sequence_id: u64) -> IpcMessage {
    IpcMessage::request(sequence_id, MessageType::GetAudioDevices)
}

/// Build a `GetEngineStatus` request message.
pub fn get_engine_status_request(sequence_id: u64) -> IpcMessage {
    IpcMessage::request(sequence_id, MessageType::GetEngineStatus)
}

/// Build a `StopCapture` request message.
pub fn stop_capture_request(sequence_id: u64) -> IpcMessage {
    IpcMessage::request(sequence_id, MessageType::StopCapture)
}

/// Build a `GetSources` request message.
pub fn get_sources_request(sequence_id: u64) -> IpcMessage {
    IpcMessage::request(sequence_id, MessageType::GetSources)
}

/// Build a `Reconfigure` request message.
pub fn reconfigure_request(
    sequence_id: u64,
    fps: u32,
    bitrate_kbps: u32,
    codec: Option<String>,
) -> IpcMessage {
    IpcMessage {
        sequence_id,
        message_type: MessageType::Reconfigure {
            fps,
            bitrate_kbps,
            codec,
        },
        payload: None,
    }
}

/// Build a `GetConfig` request message.
pub fn get_config_request(sequence_id: u64) -> IpcMessage {
    IpcMessage::request(sequence_id, MessageType::GetConfig)
}

/// Build a `SetSource` request message.
pub fn set_source_request(sequence_id: u64, source_id: String) -> IpcMessage {
    IpcMessage {
        sequence_id,
        message_type: MessageType::SetSource { source_id },
        payload: None,
    }
}

/// Build a `GetActiveSource` request message.
pub fn get_active_source_request(sequence_id: u64) -> IpcMessage {
    IpcMessage::request(sequence_id, MessageType::GetActiveSource)
}

/// Build a `ShutdownEngine` request message.
pub fn shutdown_engine_request(sequence_id: u64) -> IpcMessage {
    IpcMessage::request(sequence_id, MessageType::ShutdownEngine)
}

/// Build a `GetEncoders` request message.
pub fn get_encoders_request(sequence_id: u64) -> IpcMessage {
    IpcMessage::request(sequence_id, MessageType::GetEncoders)
}
