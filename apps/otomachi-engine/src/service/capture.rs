//! Sources and the capture lifecycle.

use super::*;

impl EngineService {
    /// Close transient capture resources before sleep, holding the clip window
    /// and the user's persisted preference.
    pub(crate) fn suspend_capture(&mut self) {
        let was_capturing = self.is_recording();
        self.resume_after_sleep |= was_capturing;
        if was_capturing && let Err(error) = self.stop_capture() {
            warn!(%error, "could not suspend the capture session");
        }
        info!(was_capturing, "Windows suspend");
    }

    /// Reopen an active session on a fresh timeline after Windows wakes.
    pub(crate) fn resume_after_suspend(&mut self) {
        let should_resume = std::mem::take(&mut self.resume_after_sleep);
        if should_resume
            && self.config.replay_enabled
            && let Err(error) = self.start_replay()
        {
            warn!(%error, "could not resume the capture session");
        }
        info!(should_resume, "Windows resume");
    }

    /// Keeps a dynamic `spec` (`process:<exe>`) that could not be resolved at
    /// startup as the configured source and waits for it in `Recovering`
    /// (ADR-020), instead of replacing it with another source. The caller must
    /// honour the returned retry. Call after [`Self::start_replay`] so recovery
    /// goes back to the right state.
    pub fn wait_for_source(&mut self, spec: &str, reason: &str) -> Option<RecoveryRetry> {
        self.capture_source_id = spec.to_string();
        self.config.capture_source_id = spec.to_string();
        self.on_fatal(reason)
    }

    /// Gives the service control of the real capture pipeline and enables
    /// real-pipeline mode. The pipeline starts with the next [`Self::set_source`]
    /// (or [`Self::reconfigure`]).
    pub fn attach_capture_runner(&mut self, mut runner: Box<dyn CaptureRunner>) {
        if !self.is_recording() {
            runner.pause();
        }
        // Startup config reaches the runner (system audio is set by the caller: `--no-audio`).
        runner.set_mic(self.config.mic_enabled, self.config.mic_device_id.clone());
        runner.set_resolution(self.config.output_resolution);
        self.real_pipeline = true;
        self.runner = Some(runner);
    }

    /// Settings changed while the program had no window. The capture still
    /// running has the old ones: it stops, and the new ones start when the
    /// program is back. A wait already under way will use them as it is.
    pub(super) fn wait_for_program(&mut self, reason: &str) {
        if self.state == EngineState::Recovering {
            return;
        }
        if let Some(runner) = self.runner.as_mut() {
            runner.stop();
        }
        self.reset_stream();
        // With recording never started, the wait begins where recovery can.
        if self.state == EngineState::Stopped
            && let Err(err) = self
                .transition(EngineState::Initializing)
                .and_then(|()| self.transition(EngineState::Ready))
        {
            warn!("cannot wait for the program: {err}");
            return;
        }
        self.pending_retry = self.on_fatal(reason);
    }

    /// The retry the last request left for its caller to honour.
    pub fn take_pending_retry(&mut self) -> Option<RecoveryRetry> {
        self.pending_retry.take()
    }

    /// True when a capture runner is attached and is currently paused.
    pub fn is_capture_paused(&self) -> bool {
        self.runner.as_ref().is_some_and(|r| r.is_paused())
    }

    /// Generation of the running pipeline; 0 when no runner is attached.
    /// Pipeline events tagged with any other generation are stale.
    pub fn capture_generation(&self) -> u64 {
        self.runner.as_ref().map_or(0, |r| r.generation())
    }

    /// Stops the real capture pipeline (process shutdown). Idempotent.
    pub fn shutdown_capture(&mut self) {
        self.recovery_token += 1;
        if let Some(runner) = self.runner.as_mut() {
            runner.stop();
        }
    }

    /// Active capture source and the resolution of its encoded stream.
    pub fn active_source(&self) -> ActiveSource {
        let (width, height) = self.stream.as_ref().map_or((0, 0), |s| s.resolution);
        ActiveSource {
            source_id: self.capture_source_id.clone(),
            width,
            height,
        }
    }

    /// Switches the capture source.
    ///
    /// With the real pipeline the source is validated and the pipeline is
    /// restarted; if that fails the previous source keeps running and the
    /// error is returned. In simulated mode the id only has to be one of the
    /// placeholder sources from [`Self::sources`].
    ///
    /// The replay buffer is cleared: packets from different sources (or
    /// different resolutions) must not end up in the same clip.
    pub fn set_source(&mut self, source_id: &str) -> Result<(), OtomachiError> {
        // With a runner, Failed is left by restarting the pipeline (below).
        if self.state == EngineState::Failed && self.runner.is_none() {
            return Err(OtomachiError::State(TransitionError {
                from: self.state,
                to: EngineState::Ready,
            }));
        }
        let source_id = source_id.trim();
        if source_id.is_empty() {
            return Err(OtomachiError::Capture("source id is empty".into()));
        }

        if self.real_pipeline {
            let (fps, bitrate) = (self.config.target_fps, self.config.target_bitrate_kbps);
            let codec = self.config.video_codec;
            if self.restart_pipeline(source_id, fps, bitrate, codec)? {
                self.cancel_recovery();
            }
        } else if source_id != "primary" && !self.sources().iter().any(|s| s.id == source_id) {
            return Err(OtomachiError::Capture(format!(
                "unknown capture source: {source_id}"
            )));
        }

        self.capture_source_id = source_id.to_string();
        self.config.capture_source_id = source_id.to_string();
        self.reset_stream();
        info!(source = source_id, "capture source changed");
        Ok(())
    }

    /// Restarts the real pipeline. Returns `Ok(false)` when no runner is
    /// attached (simulated mode or tests).
    pub(super) fn restart_pipeline(
        &mut self,
        source_id: &str,
        fps: u32,
        bitrate_kbps: u32,
        codec: Codec,
    ) -> Result<bool, OtomachiError> {
        match self.runner.as_mut() {
            Some(runner) => runner
                .restart(source_id, fps, bitrate_kbps, codec)
                .map(|()| true),
            None => Ok(false),
        }
    }

    /// Ready -> Capturing (runner resumed) or Ready (runner paused, ADR-016).
    pub(super) fn settle_runner(&mut self, capturing: bool) {
        if capturing && self.transition(EngineState::Capturing).is_ok() {
            if let Some(r) = self.runner.as_mut() {
                r.resume();
            }
        } else if let Some(r) = self.runner.as_mut() {
            r.pause();
        }
    }

    /// Start (or resume) replay capture. Idempotent while already capturing.
    pub fn start_replay(&mut self) -> Result<(), OtomachiError> {
        match self.state {
            EngineState::Capturing => return Ok(()),
            EngineState::Stopped => {
                self.transition(EngineState::Initializing)?;
                self.transition(EngineState::Ready)?;
            }
            EngineState::Ready | EngineState::Reconfiguring => {}
            EngineState::Saving => {
                // Saving is synchronous in this service; treat it as capturable.
                self.transition(EngineState::Capturing)?;
                return Ok(());
            }
            EngineState::Recovering => {
                // Recovery finishes in Capturing.
                if let Some(r) = self.recovery.as_mut() {
                    r.resume_capturing = true;
                }
                return Ok(());
            }
            EngineState::Initializing | EngineState::Failed => {
                return Err(OtomachiError::State(TransitionError {
                    from: self.state,
                    to: EngineState::Capturing,
                }));
            }
        }

        self.transition(EngineState::Capturing)?;
        if self.runner.is_some() {
            // The pipeline restarts its pts clocks on resume; pre-pause packets
            // would mix two timelines in one clip.
            self.clear_replay();
        }
        if let Some(runner) = self.runner.as_mut() {
            runner.resume();
        }
        info!(
            fps = self.config.target_fps,
            duration_s = self.config.replay_duration_seconds,
            "replay capture started"
        );
        Ok(())
    }

    /// Stop replay capture but keep the process and buffer alive.
    pub fn stop_capture(&mut self) -> Result<(), OtomachiError> {
        match self.state {
            EngineState::Capturing => {
                self.transition(EngineState::Ready)?;
                if let Some(runner) = self.runner.as_mut() {
                    runner.pause();
                }
                info!("replay capture stopped");
            }
            EngineState::Ready | EngineState::Stopped => {}
            EngineState::Saving => {
                self.transition(EngineState::Capturing)?;
                self.transition(EngineState::Ready)?;
            }
            EngineState::Reconfiguring => {
                self.transition(EngineState::Ready)?;
            }
            EngineState::Recovering => {
                // Recovery finishes in Ready.
                if let Some(r) = self.recovery.as_mut() {
                    r.resume_capturing = false;
                }
            }
            EngineState::Initializing | EngineState::Failed => {
                return Err(OtomachiError::State(TransitionError {
                    from: self.state,
                    to: EngineState::Ready,
                }));
            }
        }
        Ok(())
    }

    /// Append one simulated compressed packet (called by the engine ticker).
    pub fn record_tick(&mut self) {
        if !self.is_recording() {
            return;
        }

        let frame_duration_ns = 1_000_000_000 / u64::from(self.config.target_fps.max(1));
        let pts = (self.frame_index as i64) * (frame_duration_ns as i64);
        let keyframe_every = u64::from(self.config.target_fps.max(1));
        let is_keyframe = keyframe_every > 0 && self.frame_index % keyframe_every == 0;

        // Simple pattern so the placeholder files are not all zeroes.
        let mut data = vec![0u8; SIMULATED_PACKET_BYTES];
        data[0] = (self.frame_index % 251) as u8;
        data[1] = if is_keyframe { 0x01 } else { 0x00 };

        let packet = CompressedPacket::new(
            Instant::now(),
            pts,
            Duration::from_nanos(frame_duration_ns),
            data,
            is_keyframe,
        );

        if let Err(err) = self.replay.append(packet) {
            warn!("replay buffer append failed: {err}");
        } else {
            self.frame_index += 1;
        }

        let usage = if self.replay.capacity() == 0 {
            0.0
        } else {
            (self.replay.len() as f64 / self.replay.capacity() as f64) * 100.0
        };
        self.config.performance_governor.update(usage);
    }

    pub(super) fn transition(&mut self, target: EngineState) -> Result<(), OtomachiError> {
        self.state.try_transition(target)?;
        self.state = target;
        Ok(())
    }
}
