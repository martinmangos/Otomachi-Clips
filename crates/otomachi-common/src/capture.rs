//! Capture source types and frame metadata.

use serde::{Deserialize, Serialize};
use std::time::Duration;

/// The source from which frames are captured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureSource {
    /// A specific application window by title/handle.
    Window { name: String },
    /// A full monitor / display.
    Monitor { id: u32, name: String },
    /// All windows of a specific process (by PID).
    Application { pid: u32 },
}

impl CaptureSource {
    pub fn label(&self) -> String {
        match self {
            CaptureSource::Window { name } => name.clone(),
            CaptureSource::Monitor { name, .. } => name.clone(),
            CaptureSource::Application { pid } => format!("PID {}", pid),
        }
    }
}

/// Metadata attached to each captured frame.
#[derive(Debug, Clone)]
pub struct FrameMeta {
    /// Monotonic timestamp when the frame was acquired (high-resolution).
    pub timestamp: std::time::Instant,
    /// Presentation timestamp in the encoder's timebase.
    pub pts: i64,
    /// Duration of this frame in the same timebase.
    pub duration: Duration,
    /// Whether this is a keyframe (random access point).
    pub is_keyframe: bool,
}

impl FrameMeta {
    pub fn new(
        timestamp: std::time::Instant,
        pts: i64,
        duration: Duration,
        is_keyframe: bool,
    ) -> Self {
        Self {
            timestamp,
            pts,
            duration,
            is_keyframe,
        }
    }
}
