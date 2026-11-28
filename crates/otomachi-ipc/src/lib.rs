//! # otomachi-ipc
//!
//! Named Pipe IPC protocol for inter-process communication between the
//! `otomachi-engine` (capture process) and the WinUI 3 dashboard (UI process).
//!
//! ## Design
//!
//! Messages are typed, versioned structs serialized with Serde into JSON.
//! Each message has a `message_type` discriminator and a `sequence_id` for
//! request-response matching. The transport layer wraps messages in a length-prefixed
//! frame: `[4-byte big-endian length][JSON payload]`.
//!
//! ## Protocol version
//!
//! Version 1.0.0 — stable API surface for engine ↔ desktop communication.

use serde::{Deserialize, Serialize};
use std::time::Duration;

#[cfg(windows)]
pub mod transport;

// ─── Message Types ──────────────────────────────────────────────────────────

/// Unique identifiers for each IPC message type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MessageType {
    /// Request: Get current engine status.
    GetEngineStatus,
    /// Response: Engine status report.
    EngineStatusResponse(EngineStatus),
    /// Request: Start a replay capture session.
    StartReplay,
    /// Request: Save the current replay as a clip. `source` (`"ui"`, `"tray"`
    /// or `"hotkey"`) only labels the saved-clip notification; absent = `"ui"`.
    SaveReplay {
        name: String,
        duration_seconds: u32,
        #[serde(default = "default_save_source")]
        source: String,
    },
    /// Response: Confirmation that replay was saved.
    ReplaySaved { clip_id: String, path: String },
    /// Request: Stop the current capture session.
    StopCapture,
    /// Request: Get list of available capture sources.
    GetSources,
    /// Response: List of capture sources.
    SourcesResponse(Vec<CaptureSourceInfo>),
    /// Request: Reconfigure engine settings mid-session. `codec` (`"h264"`,
    /// `"hevc"`, `"av1"`) is optional so older clients keep working; `None`
    /// keeps the current codec.
    Reconfigure {
        fps: u32,
        bitrate_kbps: u32,
        #[serde(default)]
        codec: Option<String>,
    },
    /// Request: Get engine configuration.
    GetConfig,
    /// Response: Current engine configuration.
    ConfigResponse(EngineConfig),
    /// Response: The request could not be completed.
    ErrorResponse { message: String },
    /// Request: Switch the capture source (`monitor:N` or `window:HWND`, as
    /// listed by `GetSources`). Restarts the capture pipeline.
    SetSource { source_id: String },
    /// Request: Get the active capture source and its stream resolution.
    GetActiveSource,
    /// Response: Active capture source. `width`/`height` are 0 while no frame
    /// has been encoded yet.
    ActiveSourceResponse {
        source_id: String,
        width: u32,
        height: u32,
    },
    /// Request: Stop the engine process. The engine answers with
    /// `EngineStatusResponse`, then stops capture and exits.
    ShutdownEngine,
    /// Request: List the video encoders available per codec (ADR-021).
    GetEncoders,
    /// Response: Video encoders found on this PC, hardware first.
    EncodersResponse(Vec<EncoderEntry>),
    /// Request: change any subset of the settings atomically (ADR-022). Answered
    /// with `EngineStatusResponse`, or `ErrorResponse` naming the invalid field
    /// (nothing is changed in that case).
    UpdateSettings(SettingsPatch),
    /// Request: list the audio endpoints (outputs and microphones).
    GetAudioDevices,
    /// Response: audio endpoints; empty in simulated mode.
    AudioDevicesResponse(Vec<AudioDeviceEntry>),
}

fn default_save_source() -> String {
    "ui".to_string()
}

fn default_true() -> bool {
    true
}

fn default_native() -> String {
    "native".to_string()
}

/// Partial settings change: every field is optional and `None` keeps the
/// current value. Sent inside `UpdateSettings`.
///
/// `mic_device_id`: absent = unchanged, `""` = use the default microphone,
/// anything else = endpoint id from `GetAudioDevices`. `output_dir`: absent =
/// unchanged, `""` = back to the library folder, else an absolute folder path.
/// `quality_preset` (`rendimiento`, `equilibrado`, `alta`, `personalizado`)
/// also sets fps and bitrate unless the same patch gives them explicitly.
/// `fps` must be 30, 60 or 120; `output_resolution` is `native`, `1080p` or `720p`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay_duration_seconds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_audio_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mic_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mic_device_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_resolution: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality_preset: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    /// `"h264"`, `"hevc"` or `"av1"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    /// `"auto"` or an encoder id from `EncodersResponse`; sets the codec too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoder: Option<String>,
}

/// An audio endpoint offered to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDeviceEntry {
    /// Endpoint id; pass it as `mic_device_id`.
    pub id: String,
    pub name: String,
    pub is_default: bool,
    /// `"render"` (speakers, loopback) or `"capture"` (microphones).
    pub kind: String,
}

/// The last clip saved since the engine started.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LastClip {
    pub id: String,
    pub path: String,
    /// Real length of the saved clip.
    pub duration_seconds: f64,
    /// `"hotkey"`, `"ui"` or `"tray"`.
    pub source: String,
}

/// A video encoder offered to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderEntry {
    /// `"h264"`, `"hevc"` or `"av1"`.
    pub codec: String,
    /// Friendly name, e.g. "NVIDIA HEVC Encoder MFT".
    pub name: String,
    pub hardware: bool,
    /// `Nvenc`, `Amf`, `Intel` or `Software` (also used for unrecognised hardware vendors).
    pub vendor: String,
    /// Stable selection id (`nvenc:h264:<luid>`, `software:h264`); empty from older engines.
    #[serde(default)]
    pub id: String,
    /// Description of the GPU the encoder runs on; empty for software.
    #[serde(default)]
    pub adapter: String,
}

/// A capture source available for recording.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureSourceInfo {
    pub id: String,
    pub name: String,
    pub kind: SourceKind,
    pub resolution: Option<(u32, u32)>,
}

/// The type of capture source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceKind {
    Window,
    Monitor,
    Application,
}

/// Current status of the capture engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineStatus {
    pub state: String, // "Stopped", "Ready", "Capturing", etc.
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub replay_duration_seconds: u32,
    pub buffer_usage_percent: f64,
    pub is_recording: bool,
    /// Friendly name of the active H.264 encoder (`None` until a stream starts).
    #[serde(default)]
    pub encoder: Option<String>,
    /// True when `encoder` is a hardware MFT, false for the CPU encoder.
    #[serde(default)]
    pub encoder_hardware: Option<bool>,
    /// Last fatal pipeline error (cleared when the pipeline restarts).
    #[serde(default)]
    pub last_error: Option<String>,
    /// Codec of the active stream (`"h264"`, `"hevc"`, `"av1"`); `None` until a stream starts.
    #[serde(default)]
    pub codec: Option<String>,
    /// Save hotkey shown to the user (the registered one when registered).
    #[serde(default)]
    pub hotkey: String,
    /// True when the OS accepted the hotkey registration.
    #[serde(default)]
    pub hotkey_registered: bool,
    /// Clips saved since the engine started (monotonic).
    #[serde(default)]
    pub clips_saved: u64,
    /// Last saved clip, for the "clip saved" overlay.
    #[serde(default)]
    pub last_clip: Option<LastClip>,
    /// Reason the last save failed (e.g. empty buffer); cleared by the next success.
    #[serde(default)]
    pub last_save_error: Option<String>,
    /// Non-fatal problem of the running pipeline (e.g. the microphone could not
    /// be opened); cleared when the pipeline restarts. Not an error state.
    #[serde(default)]
    pub warning: Option<String>,
    /// GPU the active hardware encoder runs on (`None` for software or until a stream starts).
    #[serde(default)]
    pub encoder_adapter: Option<String>,
    /// True when frames reach the encoder through the GPU path.
    #[serde(default)]
    pub gpu_path: Option<bool>,
    /// What is being captured right now ("Pantalla 1 — LG", "game.exe — title").
    #[serde(default)]
    pub capture_target: Option<String>,
}

/// Engine configuration parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineConfig {
    pub target_fps: u32,
    pub target_bitrate_kbps: u32,
    pub replay_duration_seconds: u32,
    /// Folder where new clips are written.
    pub output_path: String,
    pub capture_source_id: String,
    /// Configured video codec (`"h264"`, `"hevc"`, `"av1"`); empty from older engines.
    #[serde(default)]
    pub video_codec: String,
    /// Selected encoder id or `"auto"`; empty from older engines.
    #[serde(default)]
    pub video_encoder: String,
    /// Configured save hotkey.
    #[serde(default)]
    pub hotkey: String,
    /// Instant Replay on/off (persisted).
    #[serde(default = "default_true")]
    pub replay_enabled: bool,
    #[serde(default = "default_true")]
    pub system_audio_enabled: bool,
    #[serde(default)]
    pub mic_enabled: bool,
    /// `None` = default microphone.
    #[serde(default)]
    pub mic_device_id: Option<String>,
    /// `native`, `1080p` or `720p`.
    #[serde(default = "default_native")]
    pub output_resolution: String,
    /// `rendimiento`, `equilibrado`, `alta` or `personalizado`.
    #[serde(default)]
    pub quality_preset: String,
}

// ─── IPC Message Frame ──────────────────────────────────────────────────────

/// A single IPC message exchanged over the Named Pipe.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcMessage {
    /// Monotonically increasing sequence number for request-response matching.
    pub sequence_id: u64,
    /// Type discriminator for dispatching.
    pub message_type: MessageType,
    /// Request-specific payload (optional).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<String>,
}

impl IpcMessage {
    /// Create a new request message with no payload.
    pub fn request(sequence_id: u64, msg_type: MessageType) -> Self {
        Self {
            sequence_id,
            message_type: msg_type,
            payload: None,
        }
    }

    /// Create a response message with serialized JSON payload.
    pub fn response(sequence_id: u64, msg_type: MessageType, payload: String) -> Self {
        Self {
            sequence_id,
            message_type: msg_type,
            payload: Some(payload),
        }
    }

    /// Serialize to a JSON string.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
    }

    /// Deserialize from a JSON string.
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }
}

// ─── Named Pipe Framing ─────────────────────────────────────────────────────

/// A length-prefixed frame for the Named Pipe transport layer.
///
/// Format: `[4 bytes big-endian payload length][payload JSON]`
#[derive(Debug)]
pub struct Frame {
    pub length: usize,
    pub payload: Vec<u8>,
}

impl Frame {
    /// Encode a message into a wire frame.
    pub fn encode(msg: &IpcMessage) -> Self {
        let json = msg.to_json();
        let bytes = json.into_bytes();
        Frame {
            length: bytes.len(),
            payload: bytes,
        }
    }

    /// Decode a wire frame into a message.
    pub fn decode(frame: &[u8]) -> Result<IpcMessage, IpcError> {
        if frame.len() < 4 {
            return Err(IpcError::FrameTooShort);
        }
        let length = u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
        if frame.len() < 4 + length {
            return Err(IpcError::FrameTruncated(length));
        }
        let json_str =
            String::from_utf8(frame[4..4 + length].to_vec()).map_err(|_| IpcError::InvalidUtf8)?;
        IpcMessage::from_json(&json_str).map_err(IpcError::Serialization)
    }

    /// Encode a frame into wire bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(4 + self.payload.len());
        buf.extend_from_slice(&(self.length as u32).to_be_bytes());
        buf.extend_from_slice(&self.payload);
        buf
    }

    /// Decode wire bytes into a frame.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, IpcError> {
        if bytes.len() < 4 {
            return Err(IpcError::FrameTooShort);
        }
        let length = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        if bytes.len() < 4 + length {
            return Err(IpcError::FrameTruncated(length));
        }
        Ok(Frame {
            length,
            payload: bytes[4..4 + length].to_vec(),
        })
    }
}

// ─── Errors ─────────────────────────────────────────────────────────────────

/// Errors specific to IPC communication.
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error("frame too short: need at least 4 bytes for length header")]
    FrameTooShort,
    #[error("frame truncated: expected {0} bytes but got less")]
    FrameTruncated(usize),
    #[error("invalid UTF-8 in payload")]
    InvalidUtf8,
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("pipe closed or disconnected")]
    PipeClosed,
    #[error("timeout waiting for response: {0:?}")]
    Timeout(Duration),
    #[error("invalid message type in payload")]
    InvalidMessageType,
}

// ─── Protocol Helpers ───────────────────────────────────────────────────────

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

// ─── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_roundtrip_json() {
        let msg = IpcMessage::request(42, MessageType::GetEngineStatus);
        let json = msg.to_json();
        let restored: IpcMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(msg.sequence_id, restored.sequence_id);
        assert_eq!(msg.message_type, restored.message_type);
    }

    #[test]
    fn frame_encode_decode() {
        let msg = start_replay_request(100);
        let frame = Frame::encode(&msg);
        let decoded = Frame::decode(&frame.to_bytes()).unwrap();
        assert_eq!(decoded.sequence_id, 100);
        match decoded.message_type {
            MessageType::StartReplay => {}
            _ => panic!("expected StartReplay"),
        }
    }

    #[test]
    fn frame_too_short_fails() {
        let result = Frame::decode(&[0x00, 0x01]);
        assert!(result.is_err());
    }

    #[test]
    fn frame_truncated_fails() {
        // Write length=100 but only provide 4 bytes header
        let frame_bytes: Vec<u8> = vec![0x00, 0x00, 0x64, 0x00]; // length = 100
        let result = Frame::decode(&frame_bytes);
        assert!(result.is_err());
    }

    #[test]
    fn save_replay_request_serializes() {
        let msg = save_replay_request(5, "test_clip".to_string(), 30);
        let json = msg.to_json();
        let restored: IpcMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.sequence_id, 5);
        match &restored.message_type {
            MessageType::SaveReplay {
                name,
                duration_seconds,
                source,
            } => {
                assert_eq!(name, "test_clip");
                assert_eq!(*duration_seconds, 30);
                assert_eq!(source, "ui");
            }
            _ => panic!("expected SaveReplay"),
        }
    }

    #[test]
    fn engine_status_roundtrip() {
        let status = EngineStatus {
            state: "Capturing".to_string(),
            fps: 60,
            bitrate_kbps: 8000,
            replay_duration_seconds: 60,
            buffer_usage_percent: 45.2,
            is_recording: true,
            encoder: Some("NVIDIA H.264 Encoder MFT".to_string()),
            encoder_hardware: Some(true),
            last_error: Some("boom".to_string()),
            codec: Some("hevc".to_string()),
            hotkey: "Ctrl+Shift+F9".to_string(),
            hotkey_registered: true,
            clips_saved: 3,
            last_clip: Some(LastClip {
                id: "ab".to_string(),
                path: r"C:\clips.mp4".to_string(),
                duration_seconds: 59.9,
                source: "hotkey".to_string(),
            }),
            last_save_error: Some("replay buffer is empty".to_string()),
            warning: Some("microphone unavailable".to_string()),
            encoder_adapter: Some("AMD Radeon(TM) Graphics".to_string()),
            gpu_path: Some(true),
            capture_target: Some("Pantalla 1 — LG".to_string()),
        };
        let json = serde_json::to_string(&status).unwrap();
        let restored: EngineStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(status, restored);
    }

    #[test]
    fn engine_status_without_encoder_fields_still_parses() {
        let old = r#"{"state":"Ready","fps":60,"bitrate_kbps":8000,"replay_duration_seconds":60,"buffer_usage_percent":0.0,"is_recording":false}"#;
        let status: EngineStatus = serde_json::from_str(old).unwrap();
        assert_eq!(status.encoder, None);
        assert_eq!(status.encoder_hardware, None);
        assert_eq!(status.last_error, None);
        assert_eq!(status.codec, None);
        assert_eq!(status.hotkey, "");
        assert!(!status.hotkey_registered);
        assert_eq!(status.clips_saved, 0);
        assert_eq!(status.last_clip, None);
        assert_eq!(status.last_save_error, None);
        assert_eq!(status.warning, None);
        assert_eq!(status.encoder_adapter, None);
        assert_eq!(status.gpu_path, None);
        assert_eq!(status.capture_target, None);
    }

    #[test]
    fn save_replay_without_source_defaults_to_ui() {
        let old = r#"{"SaveReplay":{"name":"x","duration_seconds":30}}"#;
        assert_eq!(
            serde_json::from_str::<MessageType>(old).unwrap(),
            MessageType::SaveReplay {
                name: "x".to_string(),
                duration_seconds: 30,
                source: "ui".to_string()
            }
        );
        let msg = save_replay_request_from(1, "hotkey".to_string(), 60, "hotkey");
        assert!(msg.to_json().contains(r#""source":"hotkey""#));
    }

    #[test]
    fn engine_config_from_old_engine_gets_defaults() {
        let old = r#"{"target_fps":60,"target_bitrate_kbps":16000,"replay_duration_seconds":60,"output_path":"C:/clips","capture_source_id":"monitor:0"}"#;
        let config: EngineConfig = serde_json::from_str(old).unwrap();
        assert_eq!(config.video_codec, "");
        assert!(config.replay_enabled);
        assert!(config.system_audio_enabled);
        assert!(!config.mic_enabled);
        assert_eq!(config.mic_device_id, None);
        assert_eq!(config.output_resolution, "native");
    }

    #[test]
    fn update_settings_json_shape_and_empty_patch() {
        let patch = SettingsPatch {
            replay_duration_seconds: Some(120),
            hotkey: Some("Ctrl+Alt+S".to_string()),
            mic_device_id: Some(String::new()),
            ..SettingsPatch::default()
        };
        let json = serde_json::to_string(&MessageType::UpdateSettings(patch.clone())).unwrap();
        assert_eq!(
            json,
            r#"{"UpdateSettings":{"replay_duration_seconds":120,"hotkey":"Ctrl+Alt+S","mic_device_id":""}}"#
        );
        assert_eq!(
            serde_json::from_str::<MessageType>(&json).unwrap(),
            MessageType::UpdateSettings(patch)
        );
        assert_eq!(
            serde_json::from_str::<MessageType>(r#"{"UpdateSettings":{}}"#).unwrap(),
            MessageType::UpdateSettings(SettingsPatch::default())
        );
    }

    #[test]
    fn audio_devices_messages_roundtrip() {
        assert_eq!(
            serde_json::to_string(&MessageType::GetAudioDevices).unwrap(),
            "\"GetAudioDevices\""
        );
        let list = vec![AudioDeviceEntry {
            id: "{0.0.1.00000000}.x".to_string(),
            name: "Mic".to_string(),
            is_default: true,
            kind: "capture".to_string(),
        }];
        let resp = IpcMessage::response(
            1,
            MessageType::AudioDevicesResponse(list.clone()),
            String::new(),
        );
        assert_eq!(
            IpcMessage::from_json(&resp.to_json()).unwrap().message_type,
            MessageType::AudioDevicesResponse(list)
        );
    }

    #[test]
    fn capture_source_info_roundtrip() {
        let src = CaptureSourceInfo {
            id: "win-001".to_string(),
            name: "Valorant".to_string(),
            kind: SourceKind::Window,
            resolution: Some((1920, 1080)),
        };
        let json = serde_json::to_string(&src).unwrap();
        let restored: CaptureSourceInfo = serde_json::from_str(&json).unwrap();
        assert_eq!(src.id, restored.id);
        assert_eq!(src.kind, restored.kind);
    }

    #[test]
    fn source_kind_serialization() {
        for kind in [
            SourceKind::Window,
            SourceKind::Monitor,
            SourceKind::Application,
        ] {
            let json = serde_json::to_string(&kind).unwrap();
            let restored: SourceKind = serde_json::from_str(&json).unwrap();
            assert_eq!(kind, restored);
        }
    }

    #[test]
    fn message_type_discriminant() {
        // Verify each MessageType variant can be serialized and deserialized
        let variants = [
            MessageType::GetEngineStatus,
            MessageType::StartReplay,
            MessageType::StopCapture,
            MessageType::GetSources,
        ];
        for v in &variants {
            let json = serde_json::to_string(v).unwrap();
            let restored: MessageType = serde_json::from_str(&json).unwrap();
            assert_eq!(*v, restored);
        }
    }

    #[test]
    fn set_source_roundtrip_over_frame() {
        let msg = set_source_request(7, "window:131350".to_string());
        let decoded = Frame::decode(&Frame::encode(&msg).to_bytes()).unwrap();
        assert_eq!(decoded.sequence_id, 7);
        assert_eq!(
            decoded.message_type,
            MessageType::SetSource {
                source_id: "window:131350".to_string()
            }
        );
        assert!(decoded.payload.is_none());
    }

    #[test]
    fn get_active_source_roundtrip() {
        let msg = get_active_source_request(8);
        let decoded = Frame::decode(&Frame::encode(&msg).to_bytes()).unwrap();
        assert_eq!(decoded.sequence_id, 8);
        assert_eq!(decoded.message_type, MessageType::GetActiveSource);
    }

    #[test]
    fn active_source_response_roundtrip() {
        let msg = IpcMessage::response(
            9,
            MessageType::ActiveSourceResponse {
                source_id: "monitor:1".to_string(),
                width: 2560,
                height: 1440,
            },
            String::new(),
        );
        let restored = IpcMessage::from_json(&msg.to_json()).unwrap();
        assert_eq!(restored.message_type, msg.message_type);
        assert_eq!(
            restored.message_type,
            MessageType::ActiveSourceResponse {
                source_id: "monitor:1".to_string(),
                width: 2560,
                height: 1440,
            }
        );
    }

    #[test]
    fn shutdown_engine_roundtrip() {
        let msg = shutdown_engine_request(10);
        let decoded = Frame::decode(&Frame::encode(&msg).to_bytes()).unwrap();
        assert_eq!(decoded.sequence_id, 10);
        assert_eq!(decoded.message_type, MessageType::ShutdownEngine);
        assert_eq!(
            serde_json::to_string(&MessageType::ShutdownEngine).unwrap(),
            "\"ShutdownEngine\""
        );
    }

    #[test]
    fn existing_wire_format_is_unchanged() {
        // Clients built before the source-selection messages must keep working.
        let json = r#"{"sequence_id":3,"message_type":"GetSources"}"#;
        let msg = IpcMessage::from_json(json).unwrap();
        assert_eq!(msg.message_type, MessageType::GetSources);
        assert_eq!(
            serde_json::to_string(&MessageType::StopCapture).unwrap(),
            "\"StopCapture\""
        );
        let err = MessageType::ErrorResponse {
            message: "x".to_string(),
        };
        assert_eq!(
            serde_json::to_string(&err).unwrap(),
            r#"{"ErrorResponse":{"message":"x"}}"#
        );
    }

    #[test]
    fn reconfigure_without_codec_still_parses() {
        let old = r#"{"Reconfigure":{"fps":60,"bitrate_kbps":16000}}"#;
        assert_eq!(
            serde_json::from_str::<MessageType>(old).unwrap(),
            MessageType::Reconfigure {
                fps: 60,
                bitrate_kbps: 16_000,
                codec: None
            }
        );
    }

    #[test]
    fn reconfigure_with_codec_roundtrips() {
        let msg = reconfigure_request(11, 60, 16_000, Some("hevc".to_string()));
        let decoded = Frame::decode(&Frame::encode(&msg).to_bytes()).unwrap();
        assert_eq!(decoded.message_type, msg.message_type);
        assert!(msg.to_json().contains(r#""codec":"hevc""#));
    }

    #[test]
    fn encoders_messages_roundtrip() {
        let req = get_encoders_request(12);
        let decoded = Frame::decode(&Frame::encode(&req).to_bytes()).unwrap();
        assert_eq!(decoded.message_type, MessageType::GetEncoders);

        let entries = vec![EncoderEntry {
            codec: "hevc".to_string(),
            name: "NVIDIA HEVC Encoder MFT".to_string(),
            hardware: true,
            vendor: "Nvenc".to_string(),
            id: "nvenc:hevc:00000000000000ab".to_string(),
            adapter: "NVIDIA GeForce".to_string(),
        }];
        let resp = IpcMessage::response(
            12,
            MessageType::EncodersResponse(entries.clone()),
            String::new(),
        );
        let restored = IpcMessage::from_json(&resp.to_json()).unwrap();
        assert_eq!(
            restored.message_type,
            MessageType::EncodersResponse(entries)
        );
    }

    #[test]
    fn unknown_message_type_is_rejected() {
        let json = r#"{"sequence_id":1,"message_type":"SetSourceTypo"}"#;
        assert!(IpcMessage::from_json(json).is_err());
    }

    #[test]
    fn sequence_id_monotonic() {
        for seq in 0..1000u64 {
            let msg = IpcMessage::request(seq, MessageType::GetEngineStatus);
            assert_eq!(msg.sequence_id, seq);
        }
    }
}
