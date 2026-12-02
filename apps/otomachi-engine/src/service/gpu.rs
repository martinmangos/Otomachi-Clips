//! What the GPU choice (ADR-053) needs from the service, and what it tells the
//! app about it.

use std::time::Duration;

use super::*;

/// What the status says when the recording falls behind; the app puts it in
/// plain words.
pub const RECORDING_BEHIND: &str = "the recording falls behind: the GPU is too busy";

/// The recording as the GPU watcher sees it at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuView {
    /// The configured source spec.
    pub source: String,
    pub preference: GpuPreference,
    /// Recording is on, even while it is being recovered.
    pub recording: bool,
    /// The running stream has produced video.
    pub has_video: bool,
    /// The program recorded has no window on screen.
    pub away: bool,
    /// What the replay memory holds at most.
    pub replay: Duration,
    /// The counters of the running pipeline: how well the recording goes.
    pub stats: Option<crate::pipeline::StatsSnapshot>,
}

impl EngineService {
    #[must_use]
    pub fn gpu_view(&self) -> GpuView {
        let recording = match self.state {
            EngineState::Capturing | EngineState::Saving => true,
            EngineState::Recovering => self.recovery.as_ref().is_some_and(|r| r.resume_capturing),
            EngineState::Failed => self.config.replay_enabled,
            _ => false,
        };
        GpuView {
            source: self.capture_source_id.clone(),
            preference: self.config.capture_gpu,
            recording,
            has_video: self.stream.is_some(),
            away: self
                .runner
                .as_ref()
                .is_some_and(|r| r.is_away(&self.capture_source_id)),
            replay: Duration::from_secs(u64::from(self.config.replay_duration_seconds)),
            stats: self.runner.as_ref().and_then(|r| r.stats()),
        }
    }

    /// Records on `adapter` from now (`None`: the process's default GPU). The
    /// pipeline restarts, so the replay memory starts again (ADR-054).
    pub fn set_capture_adapter(&mut self, adapter: Option<otomachi_common::AdapterId>) {
        let Some(runner) = self.runner.as_mut() else {
            return;
        };
        runner.set_adapter(adapter);
        if !self.config.replay_enabled || self.state == EngineState::Stopped {
            return;
        }
        // What a pipeline start needs is the same as for a new source.
        let source = self.capture_source_id.clone();
        if let Err(error) = self.set_source(&source) {
            // A program with no window starts on the new GPU when it is back.
            warn!(%error, "the recording will use the new GPU when it can start");
        }
    }

    /// Says in the status that the recording falls behind, or no longer does.
    pub fn set_recording_behind(&mut self, behind: bool) {
        if behind {
            self.last_warning = Some(RECORDING_BEHIND.to_string());
        } else if self.last_warning.as_deref() == Some(RECORDING_BEHIND) {
            self.last_warning = None;
        }
    }

    /// Tells the app which GPU records. Only for a PC with two to choose from.
    pub fn set_capture_gpu(&mut self, gpu: CaptureGpu) {
        self.capture_gpu = Some(gpu);
    }
}
