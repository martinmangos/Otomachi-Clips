//! Application-level error types with contextual information.

/// Top-level error for OtomachiClips operations.
#[derive(Debug, thiserror::Error)]
pub enum OtomachiError {
    #[error("configuration error: {0}")]
    Config(#[from] crate::config::ConfigError),

    #[error("state transition error: {0}")]
    State(#[from] crate::state::TransitionError),

    #[error("capture failed: {0}")]
    Capture(String),

    #[error("encoding failed: {0}")]
    Encoding(String),

    #[error("audio capture failed: {0}")]
    Audio(String),

    #[error("replay buffer error: {0}")]
    Replay(String),

    #[error("media / muxing error: {0}")]
    Media(String),

    #[error("storage / file error: {0}")]
    Storage(String),

    #[error("IPC communication error: {0}")]
    Ipc(String),

    #[error("device lost or access lost: {0}")]
    Device(String),

    #[error("permission denied: {0}")]
    Permission(String),

    #[error("fatal error in engine: {0}")]
    Fatal(String),

    #[error("driver compatibility issue: {0}")]
    Driver(String),

    #[error("feature not supported on this platform: {0}")]
    Unsupported(String),
}

/// Result type alias for OtomachiClips operations.
pub type Result<T> = std::result::Result<T, OtomachiError>;

/// Severity levels for diagnostic messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
    Debug,
    Trace,
}

impl Severity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Severity::Error => "ERROR",
            Severity::Warning => "WARN",
            Severity::Info => "INFO",
            Severity::Debug => "DEBUG",
            Severity::Trace => "TRACE",
        }
    }
}
