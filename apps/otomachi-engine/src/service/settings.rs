//! Changing settings atomically.

mod plan;

use super::*;
use plan::{invalid, plan_settings};

/// Replacement replay buffers (video, audio) when their capacity changes.
type Buffers = Option<(ReplayBuffer, ReplayBuffer)>;

/// Whether the running pipeline must be restarted to apply `next`.
fn needs_restart(old: &EngineConfig, next: &EngineConfig) -> bool {
    next.target_fps != old.target_fps
        || next.target_bitrate_kbps != old.target_bitrate_kbps
        || next.video_codec != old.video_codec
        || next.output_resolution != old.output_resolution
        || next.system_audio_enabled != old.system_audio_enabled
        || next.mic_enabled != old.mic_enabled
        || (next.mic_enabled && next.mic_device_id != old.mic_device_id)
}

fn new_buffers(old: &EngineConfig, next: &EngineConfig) -> Result<Buffers, OtomachiError> {
    if next.replay_duration_seconds == old.replay_duration_seconds
        && next.target_fps == old.target_fps
    {
        return Ok(None);
    }
    let new_buffer = |capacity| {
        ReplayBuffer::new(capacity, EvictionPolicy::Fifo)
            .map_err(|e| OtomachiError::Replay(e.to_string()))
    };
    Ok(Some((
        new_buffer(replay_capacity(next))?,
        new_buffer(audio_capacity(next))?,
    )))
}

impl EngineService {
    /// Apply new FPS/bitrate/codec settings at runtime (the `Reconfigure`
    /// message). Same code path as [`Self::update_settings`], but any fps in
    /// 1..=240 instead of the UI's 30/60/120.
    ///
    /// `codec` is a wire name (`h264`, `hevc`, `av1`); `None` keeps the current
    /// one. Switching to HEVC/AV1 requires a hardware encoder on this PC
    /// (ADR-021); unknown names are rejected.
    pub fn reconfigure(
        &mut self,
        fps: u32,
        bitrate_kbps: u32,
        codec: Option<&str>,
    ) -> Result<(), OtomachiError> {
        let patch = SettingsPatch {
            fps: Some(fps),
            bitrate_kbps: Some(bitrate_kbps),
            codec: codec.map(str::to_string),
            ..SettingsPatch::default()
        };
        self.apply_settings(&patch, false)
    }

    /// Applies a [`SettingsPatch`] atomically (ADR-022): every field is
    /// validated first and an invalid one is returned (naming the field) with
    /// nothing changed. Afterwards the pipeline is restarted once if a
    /// capture-affecting field changed. The caller persists the config.
    ///
    /// Changing `replay_duration_seconds` or fps recreates the replay buffers,
    /// which empties them: the last seconds are lost, the pipeline keeps running.
    pub fn update_settings(&mut self, patch: &SettingsPatch) -> Result<(), OtomachiError> {
        self.apply_settings(patch, true)
    }

    fn apply_settings(
        &mut self,
        patch: &SettingsPatch,
        strict_fps: bool,
    ) -> Result<(), OtomachiError> {
        let (next, hotkey) = plan_settings(self, patch, strict_fps)?;
        let restart = needs_restart(&self.config, &next);

        // Everything that can fail without touching the running engine goes first.
        let buffers = new_buffers(&self.config, &next)?;
        let new_dir = next
            .output_dir
            .clone()
            .unwrap_or_else(|| self.library_dir.clone());
        if new_dir != self.output_dir {
            prepare_clip_dir(&new_dir)?;
        }

        // Hotkey before the restart: a taken combo must change nothing. The
        // previous combo is re-registered if the restart then fails.
        let previous_hotkey = self.active_hotkey().map(str::to_string);
        self.rebind_hotkey(hotkey.as_deref())?;
        let mut away = None;
        if restart {
            match self.restart_with(&next) {
                Ok(reason) => away = reason,
                Err(err) => {
                    self.roll_back(previous_hotkey.as_deref());
                    return Err(err);
                }
            }
        }
        self.commit_settings(next, buffers, new_dir)?;
        if let Some(reason) = away {
            self.wait_for_program(&reason);
        }
        info!(
            fps = self.config.target_fps,
            bitrate_kbps = self.config.target_bitrate_kbps,
            codec = self.config.video_codec.as_str(),
            restarted = restart,
            "engine settings updated"
        );
        Ok(())
    }

    fn rebind_hotkey(&mut self, combo: Option<&str>) -> Result<(), OtomachiError> {
        let (Some(combo), Some(binding)) = (combo, self.hotkey.as_mut()) else {
            return Ok(());
        };
        binding.rebind(combo).map_err(|e| match e {
            HotkeyError::Register { .. } => OtomachiError::Config(ConfigError::HotkeyInUse),
            other => invalid("hotkey", other.to_string()),
        })
    }

    /// Restarts the pipeline with `next`. The config is still the old one; on
    /// error the caller rolls back. A program with no window is no error: its
    /// reason comes back, and `next` applies when the program does.
    fn restart_with(&mut self, next: &EngineConfig) -> Result<Option<String>, OtomachiError> {
        let was_capturing = self.is_recording();
        if was_capturing {
            self.transition(EngineState::Reconfiguring)?;
        }
        let audio_changed = next.system_audio_enabled != self.config.system_audio_enabled;
        if let Some(runner) = self.runner.as_mut() {
            if audio_changed {
                runner.set_audio(next.system_audio_enabled);
            }
            runner.set_mic(next.mic_enabled, next.mic_device_id.clone());
            runner.set_resolution(next.output_resolution);
        }
        let source_id = self.capture_source_id.clone();
        let restarted = self.restart_pipeline(
            &source_id,
            next.target_fps,
            next.target_bitrate_kbps,
            next.video_codec,
        );
        if matches!(restarted, Ok(true)) {
            self.cancel_recovery();
            self.reset_stream();
        }
        if was_capturing {
            self.transition(EngineState::Capturing)?;
        }
        match restarted {
            Ok(_) => Ok(None),
            Err(err) if self.runner.as_ref().is_some_and(|r| r.is_away(&source_id)) => {
                Ok(Some(err.to_string()))
            }
            Err(err) => Err(err),
        }
    }

    /// Gives the runner and the hotkey back their previous (current config) values.
    fn roll_back(&mut self, previous_hotkey: Option<&str>) {
        if let Some(runner) = self.runner.as_mut() {
            runner.set_audio(self.config.system_audio_enabled);
            runner.set_mic(self.config.mic_enabled, self.config.mic_device_id.clone());
            runner.set_resolution(self.config.output_resolution);
        }
        // shortcut: if no hotkey was registered before, the new one stays registered.
        if let (Some(previous), Some(binding)) = (previous_hotkey, self.hotkey.as_mut()) {
            let _ = binding.rebind(previous);
        }
    }

    fn commit_settings(
        &mut self,
        next: EngineConfig,
        buffers: Buffers,
        new_dir: PathBuf,
    ) -> Result<(), OtomachiError> {
        let replay_enabled_changed = next.replay_enabled != self.config.replay_enabled;
        self.config = next;
        if let Some((replay, audio_replay)) = buffers {
            self.replay = replay;
            self.audio_replay = audio_replay;
        }
        if new_dir != self.output_dir {
            self.storage.add_clip_dir(&new_dir);
            self.output_dir = new_dir;
        }
        match (replay_enabled_changed, self.config.replay_enabled) {
            (true, true) => self.start_replay(),
            (true, false) => self.stop_capture(),
            (false, _) => Ok(()),
        }
    }
}
