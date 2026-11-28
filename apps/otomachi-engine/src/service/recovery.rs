//! Automatic recovery from fatal pipeline errors (ADR-020).

use super::*;

/// Waits before each automatic recovery attempt after a fatal pipeline error
/// (ADR-020). The length is the number of attempts.
pub const RECOVERY_BACKOFF: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
];

/// Retry period while the configured source is dynamic (`auto` / `process:<exe>`):
/// the game may stay closed for a long time, so recovery never gives up.
pub const DYNAMIC_RETRY_DELAY: Duration = Duration::from_secs(2);

/// Wait before recovery attempt number `attempts` (0-based); `None` = give up.
/// Dynamic sources retry forever, at most [`DYNAMIC_RETRY_DELAY`] apart.
#[must_use]
pub fn recovery_delay(attempts: usize, dynamic: bool) -> Option<Duration> {
    let base = RECOVERY_BACKOFF.get(attempts).copied();
    if dynamic {
        Some(base.map_or(DYNAMIC_RETRY_DELAY, |d| d.min(DYNAMIC_RETRY_DELAY)))
    } else {
        base
    }
}

/// A restarted pipeline that emits no stream in this time counts as a failed
/// attempt (e.g. a minimized window delivers no frames).
pub const RECOVERY_STREAM_TIMEOUT: Duration = Duration::from_secs(10);

/// Ask the caller to call [`EngineService::retry_recovery`] with `token`
/// after `delay` (never sleeping under the service lock).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryRetry {
    pub token: u64,
    pub delay: Duration,
}

/// Progress of an automatic recovery (state `Recovering`, or `Failed` after it gave up).
pub(super) struct Recovery {
    /// Restarts already issued.
    pub(super) attempts: usize,
    /// A restart succeeded and the new stream has not started yet.
    pub(super) awaiting_stream: bool,
    /// Go back to `Capturing` (not `Ready`) once recovered.
    pub(super) resume_capturing: bool,
}
