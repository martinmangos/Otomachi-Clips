//! # otomachi-ipc
//!
//! Named Pipe IPC protocol for inter-process communication between the
//! `otomachi-engine` (capture process) and the dashboard (`apps/otomachi-winui`, which
//! implements the same protocol in C#).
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

mod requests;
pub use requests::*;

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
    /// Request: Switch the capture source: `primary` (the main monitor, followed
    /// if it changes), `auto`, or an id listed by `GetSources`. Restarts the
    /// capture pipeline.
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
    /// Request: a picture of a source listed by `GetSources` (or `auto`).
    GetSourcePreview { source_id: String },
    /// Response: a base64 JPEG, or `None` when the source cannot be pictured
    /// (not running, minimized, protected or simulated mode).
    SourcePreviewResponse {
        source_id: String,
        jpeg_base64: Option<String>,
    },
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
    /// Which GPU records on a PC with two: `auto`, `power_saving` or
    /// `high_performance` (ADR-053).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_gpu: Option<String>,
}

/// The GPU recording on a PC where there are two to choose from (ADR-053).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureGpu {
    /// The adapter's name as Windows gives it.
    pub name: String,
    pub high_performance: bool,
    /// The high-performance one could not record; the other one is in use
    /// until the recorder starts again.
    pub high_performance_failed: bool,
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
    /// Friendly name, e.g. "NVIDIA HEVC Encoder MFT"; empty when unavailable
    /// and Windows registers none.
    pub name: String,
    pub hardware: bool,
    pub status: EncoderStatus,
    /// Frames per second at 1920x1080 measured on this PC (ADR-033).
    pub fps_1080p: Option<u32>,
}

/// What this PC is known to do with an encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EncoderStatus {
    /// Registered in Windows; nothing was measured.
    Untested,
    /// Registered; being measured now.
    Testing,
    /// Measured: sustains at least 1080p60 with room for a game.
    Ready,
    /// Measured: encodes, but below 1080p60 with room for a game.
    Slow,
    /// No hardware route of this codec works.
    Unavailable,
}

/// A capture source available for recording.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureSourceInfo {
    pub id: String,
    /// "Pantalla N" for a monitor, the window title for a program.
    pub name: String,
    pub kind: SourceKind,
    pub resolution: Option<(u32, u32)>,
    /// The main monitor.
    pub primary: bool,
    /// Model of the screen behind a monitor, when it says one.
    pub model: Option<String>,
    /// A built-in screen (a laptop's own panel).
    pub internal: bool,
    /// Full path of a program's executable, for its icon and display name.
    pub app_path: Option<String>,
    /// A program whose windows are all minimized: nothing to see until restored.
    pub minimized: bool,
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
    /// `None` when this PC has nothing to choose between.
    #[serde(default)]
    pub capture_gpu: Option<CaptureGpu>,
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
    /// `auto`, `power_saving` or `high_performance`; empty from older engines.
    #[serde(default)]
    pub capture_gpu: String,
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

// ─── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests;
