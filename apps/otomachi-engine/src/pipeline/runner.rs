//! The service's view of a running pipeline, and event delivery.

use std::sync::Arc;

use otomachi_common::OtomachiError;
use tokio::sync::Mutex;
use tokio::sync::mpsc::Receiver;

use super::TaggedEvent;
use crate::service::{EngineService, RecoveryRetry};

/// Owner of the running capture pipeline, as seen by the engine service.
///
/// Implementations must validate the new source *before* stopping the current
/// pipeline, so a bad source leaves the running capture untouched.
pub trait CaptureRunner: Send {
    /// Replaces the running pipeline with one for `source_id`.
    ///
    /// # Errors
    /// Returns an error (and keeps the current pipeline) if the source is
    /// invalid or unavailable.
    fn restart(
        &mut self,
        source_id: &str,
        fps: u32,
        bitrate_kbps: u32,
        codec: otomachi_common::Codec,
    ) -> Result<(), OtomachiError>;

    /// Whether `source_id` names a program with no window to record right now
    /// (closed, or minimized): why a restart for it fails, and not for good.
    fn is_away(&self, _source_id: &str) -> bool {
        false
    }

    /// Generation of the current pipeline (0 before the first start).
    fn generation(&self) -> u64;

    /// Stops the current pipeline, if any, and waits for it to finish.
    fn stop(&mut self);

    /// Pauses capture and encoding, retaining the configuration for resume.
    fn pause(&mut self) {}

    /// Resumes capture and encoding after a pause.
    fn resume(&mut self) {}

    /// True when capture and encoding are currently paused.
    fn is_paused(&self) -> bool {
        false
    }

    /// Enables or disables system audio for the pipelines started after this call.
    fn set_audio(&mut self, _enabled: bool) {}

    /// Microphone settings for the pipelines started after this call
    /// (`device_id` `None` = default capture device).
    fn set_mic(&mut self, _enabled: bool, _device_id: Option<String>) {}

    /// Output resolution for the pipelines started after this call.
    fn set_resolution(&mut self, _resolution: otomachi_common::OutputResolution) {}

    /// What was measured on this PC, for the pipelines started after this call.
    fn set_capabilities(&mut self, _capabilities: &crate::capabilities::Capabilities) {}

    /// The GPU for the pipelines started after this call (`None`: the
    /// process's default one, ADR-054).
    fn set_adapter(&mut self, _adapter: Option<otomachi_common::AdapterId>) {}

    /// The counters of the running pipeline; `None` while none runs.
    fn stats(&self) -> Option<crate::pipeline::StatsSnapshot> {
        None
    }
}

/// Feeds tagged pipeline events into the service until the channel closes.
///
/// Events whose generation no longer matches the runner's current generation
/// are discarded. The check happens under the service lock, so an event can
/// never be applied after a restart has completed.
pub async fn forward_events(mut rx: Receiver<TaggedEvent>, service: Arc<Mutex<EngineService>>) {
    while let Some((generation, event)) = rx.recv().await {
        let mut guard = service.lock().await;
        if guard.capture_generation() != generation {
            continue;
        }
        if let Some(retry) = guard.handle_pipeline_event(event) {
            drop(guard);
            spawn_recovery(Arc::clone(&service), retry);
        }
    }
}

/// Sleeps (without the service lock) and then runs the recovery attempt,
/// following up while restarts keep failing. See ADR-020.
pub fn spawn_recovery(service: Arc<Mutex<EngineService>>, mut retry: RecoveryRetry) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(retry.delay).await;
            let next = service.lock().await.retry_recovery(retry.token);
            match next {
                Some(n) => retry = n,
                None => break,
            }
        }
    });
}
