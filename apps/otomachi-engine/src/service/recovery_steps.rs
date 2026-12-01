//! The recovery state machine of the service.

use super::*;

/// Past the first attempts, one line this often: about five minutes.
const WAITING_LOG_EVERY: usize = 150;

impl EngineService {
    /// A manual restart succeeded: drop pending retries and leave `Recovering`/`Failed`.
    pub(super) fn cancel_recovery(&mut self) {
        self.recovery_token += 1;
        let resume = self.recovery.take().is_some_and(|r| r.resume_capturing);
        if matches!(self.state, EngineState::Recovering | EngineState::Failed)
            && self.transition(EngineState::Ready).is_ok()
        {
            self.settle_runner(resume);
        }
    }

    /// Fatal pipeline error: start (or continue) the automatic recovery.
    pub(super) fn on_fatal(&mut self, reason: &str) -> Option<RecoveryRetry> {
        if self.runner.is_none() {
            self.fail(reason);
            return None;
        }
        match self.state {
            EngineState::Recovering => {
                // Repeats from a pipeline that was already replaced are not new failures.
                if !self.recovery.as_ref().is_some_and(|r| r.awaiting_stream) {
                    return None;
                }
            }
            EngineState::Ready | EngineState::Capturing => {
                let resume_capturing = self.is_recording();
                if self.transition(EngineState::Recovering).is_err() {
                    self.fail(reason);
                    return None;
                }
                self.recovery = Some(Recovery {
                    attempts: 0,
                    awaiting_stream: false,
                    resume_capturing,
                });
            }
            _ => {
                self.fail(reason);
                return None;
            }
        }
        self.schedule_retry(reason)
    }

    /// Plans the next attempt, or gives up with `Failed` after the last one.
    pub(super) fn schedule_retry(&mut self, reason: &str) -> Option<RecoveryRetry> {
        let attempts = self.recovery.as_mut().map(|r| {
            r.awaiting_stream = false;
            r.attempts
        })?;
        let dynamic = crate::pipeline::parse_dynamic_source(&self.capture_source_id).is_some();
        let Some(delay) = recovery_delay(attempts, dynamic) else {
            let message = format!(
                "Capture failed and could not recover after {} attempts: {reason}",
                RECOVERY_BACKOFF.len()
            );
            self.fail(&message);
            return None;
        };
        // A program may stay away for hours: said at first, then now and then,
        // so that waiting does not push older logs out.
        if attempts < RECOVERY_BACKOFF.len() || attempts % WAITING_LOG_EVERY == 0 {
            warn!(
                attempt = attempts + 1,
                delay_s = delay.as_secs(),
                reason,
                "capture failed; scheduling recovery"
            );
        }
        self.last_error = Some(reason.to_string());
        self.recovery_token += 1;
        Some(RecoveryRetry {
            token: self.recovery_token,
            delay,
        })
    }

    /// Runs the attempt planned by a [`RecoveryRetry`]: restarts the pipeline
    /// with the same source and config. A no-op when the token is stale (the
    /// user acted meanwhile). Returns the next retry if the restart itself failed.
    pub fn retry_recovery(&mut self, token: u64) -> Option<RecoveryRetry> {
        if token != self.recovery_token || self.state != EngineState::Recovering {
            return None;
        }
        let rec = self.recovery.as_mut()?;
        if rec.awaiting_stream {
            return self.schedule_retry(&format!(
                "no video frames within {} s after restarting the capture",
                RECOVERY_STREAM_TIMEOUT.as_secs()
            ));
        }
        rec.attempts += 1;
        let source_id = self.capture_source_id.clone();
        let (fps, bitrate) = (self.config.target_fps, self.config.target_bitrate_kbps);
        let codec = self.config.video_codec;
        match self.restart_pipeline(&source_id, fps, bitrate, codec) {
            Ok(_) => {
                // New stream, new pts timeline (ADR-016): drop the old one's buffers.
                let last_error = self.last_error.take();
                self.reset_stream();
                self.last_error = last_error;
                if let Some(r) = self.recovery.as_mut() {
                    r.awaiting_stream = true;
                }
                // A paused pipeline (recovering from Ready) never produces the
                // stream event; `finish_recovery` pauses it again if needed.
                if let Some(r) = self.runner.as_mut() {
                    r.resume();
                }
                Some(RecoveryRetry {
                    token: self.recovery_token,
                    delay: RECOVERY_STREAM_TIMEOUT,
                })
            }
            Err(err) => self.schedule_retry(&err.to_string()),
        }
    }

    /// The new pipeline produced its stream: back to the pre-failure state.
    pub(super) fn finish_recovery(&mut self) {
        let resume = self.recovery.take().is_some_and(|r| r.resume_capturing);
        self.last_error = None;
        if self.transition(EngineState::Ready).is_ok() {
            self.settle_runner(resume);
        }
        info!("capture recovered");
    }

    /// Move to `Failed` after a fatal error, respecting the state machine.
    pub fn fail(&mut self, reason: &str) {
        error!(reason, "fatal engine error");
        self.last_error = Some(reason.to_string());
        self.recovery_token += 1;
        match self.transition(EngineState::Failed) {
            Ok(()) => {}
            Err(err) => warn!("cannot enter Failed from {}: {err}", self.state.as_str()),
        }
    }
}
