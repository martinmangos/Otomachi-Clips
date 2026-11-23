//! # clipcore-ipc
//!
//! Named Pipe IPC protocol for inter-process communication between the
//! `clipcore-engine` (capture process) and `clipcore-desktop` (UI process).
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
    /// Request: Save the current replay as a clip.
    SaveReplay { name: String, duration_seconds: u32 },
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
}

/// Engine configuration parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineConfig {
    pub target_fps: u32,
    pub target_bitrate_kbps: u32,
    pub replay_duration_seconds: u32,
    pub output_path: String,
    pub capture_source_id: String,
    /// Configured video codec (`"h264"`, `"hevc"`, `"av1"`); empty from older engines.
    #[serde(default)]
    pub video_codec: String,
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
    IpcMessage {
        sequence_id,
        message_type: MessageType::SaveReplay {
            name,
            duration_seconds,
        },
        payload: None,
    }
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
            } => {
                assert_eq!(name, "test_clip");
                assert_eq!(*duration_seconds, 30);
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
