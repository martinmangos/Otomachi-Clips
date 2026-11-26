//! Shared metadata for captured clips.

use serde::{Deserialize, Serialize};

/// Metadata for a saved clip.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipMetadata {
    /// Unique identifier (UUID).
    pub id: String,
    /// Start timestamp in nanoseconds since epoch.
    pub start_timestamp: u64,
    /// End timestamp in nanoseconds since epoch.
    pub end_timestamp: u64,
    /// Path to the exported video file.
    pub file_path: String,
    /// Resolution string (e.g., "1920x1080").
    pub resolution: String,
    /// Capture FPS.
    pub fps: u32,
    /// Target bitrate in kbps.
    pub bitrate_kbps: u32,
    /// Quality preset used.
    pub quality_preset: String,
    /// Timestamp of when the clip was created (nanos since epoch).
    pub created_at: u64,
}
