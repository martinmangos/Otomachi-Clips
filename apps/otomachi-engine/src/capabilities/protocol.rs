//! What the probe process is asked and what it answers, one JSON object per
//! line. The same types are what the cache stores.

use serde::{Deserialize, Serialize};

/// How frames reach an encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteKind {
    Texture,
    Memory,
    Software,
}

/// One route of one MFT.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredRoute {
    /// Friendly name of the MFT.
    pub backend: String,
    pub route: RouteKind,
}

/// A route of `codec` that closed the probe process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrashedRoute {
    pub codec: String,
    pub route: StoredRoute,
}

/// What was measured for one codec.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodecRecord {
    pub codec: String,
    /// The route to use; `None` when no hardware route encodes.
    pub best: Option<StoredRoute>,
    /// Speed of `best`.
    pub pixels_per_second: Option<u64>,
    /// Why nothing works.
    pub error: Option<String>,
}

/// Arguments of a probe process (`--probe-encoders <JSON>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeRequest {
    /// Codecs still to measure.
    pub codecs: Vec<String>,
    pub skip: Vec<CrashedRoute>,
}

/// One line of the probe process' standard output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ProbeLine {
    /// Written before the driver is called.
    Trying { codec: String, route: StoredRoute },
    /// A codec is done.
    Codec(CodecRecord),
    /// Every requested codec is done.
    Finished,
}
