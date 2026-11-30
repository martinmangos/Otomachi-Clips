//! Engine service: state machine, replay buffer, clip persistence and the
//! data needed by the IPC layer.
//!
//! The capture/encode pipeline currently feeds the buffer with simulated
//! packets. The Windows Graphics Capture and Media Foundation backends will
//! replace [`EngineService::record_tick`] in M1/M2 without changing the IPC
//! contract.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use otomachi_common::{
    ClipMetadata, Codec, ConfigError, EncoderId, EngineConfig, EngineState, MAX_BITRATE_KBPS,
    OtomachiError, OutputResolution, TransitionError, normalize_quality_preset, preset_params,
};
use otomachi_ipc::{
    AudioDeviceEntry, CaptureSourceInfo, EncoderEntry, EngineStatus, LastClip, SettingsPatch,
    SourceKind,
};
use otomachi_media::{AudioTrackConfig, Mp4Writer};
use otomachi_replay::{CompressedPacket, EvictionPolicy, ReplayBuffer, Timestamp};
use otomachi_storage::StorageManager;
use tracing::{error, info, warn};

use crate::hotkey::{HotkeyBinding, HotkeyError, parse_combo};
use crate::pipeline::{CaptureRunner, PipelineEvent};

/// Upper bound of AAC frames per second (48 kHz / 1024 = 46.9). Sizes the audio ring.
const AAC_FRAMES_PER_SECOND_MAX: usize = 50;
/// How far before the clip start the snapshot looks for a keyframe: one GOP
/// (1 s, ADR-008) plus margin.
const KEYFRAME_LOOKBACK_NS: u64 = 2_000_000_000;
/// Most the clip start is moved earlier to make up for a video tail dropped to match the audio.
const MAX_TAIL_COMPENSATION_NS: i64 = 100_000_000;

/// Size of a simulated compressed frame (2 KiB). Real H.264 packets will vary.
const SIMULATED_PACKET_BYTES: usize = 2048;

/// A clip that was written to disk and registered in the library.
#[derive(Debug, Clone)]
pub struct SavedClip {
    pub id: String,
    pub path: PathBuf,
    pub packet_count: usize,
    /// Real length of the clip (first pts to end of the last packet).
    pub duration_seconds: f64,
}

/// Per-stream details shown in the status (see `StreamInfo`).
struct StreamExtra {
    adapter: Option<String>,
    gpu_path: bool,
    target: Option<String>,
}

/// The active capture source as reported by `GetActiveSource`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSource {
    pub source_id: String,
    /// Resolution of the encoded stream; 0x0 until the first frame.
    pub width: u32,
    pub height: u32,
}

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
struct Recovery {
    /// Restarts already issued.
    attempts: usize,
    /// A restart succeeded and the new stream has not started yet.
    awaiting_stream: bool,
    /// Go back to `Capturing` (not `Ready`) once recovered.
    resume_capturing: bool,
}

/// Coordinates engine state, the replay buffer and clip persistence.
pub struct EngineService {
    config: EngineConfig,
    state: EngineState,
    replay: ReplayBuffer,
    /// AAC frames of the current pipeline, on the video timeline (ADR-012).
    audio_replay: ReplayBuffer,
    storage: StorageManager,
    /// Folder of `clips.db`. Fixed for the life of the process (the library is not moved).
    library_dir: PathBuf,
    /// Folder new clips are written to: `config.output_dir`, else `library_dir`.
    output_dir: PathBuf,
    frame_index: u64,
    /// True when a real capture/encode pipeline feeds this service
    /// (`handle_pipeline_event`) instead of `record_tick`.
    real_pipeline: bool,
    capture_source_id: String,
    /// Codec config of the current encoded stream (real pipeline only).
    codec_config: Option<Vec<u8>>,
    /// Codec of the current encoded stream (real pipeline only).
    stream_codec: Codec,
    /// Resolution of the current encoded stream (real pipeline only).
    stream_resolution: Option<(u32, u32)>,
    /// Latest frame copy from the pipeline; becomes the clip's thumbnail.
    last_thumbnail: Option<crate::thumbnail::Thumbnail>,
    /// AAC track of the current pipeline, once its audio stream started.
    audio_config: Option<AudioTrackConfig>,
    /// Encoder of the current stream: (backend name, is hardware).
    encoder: Option<(String, bool)>,
    /// GPU, frame path and capture target of the current stream.
    stream_extra: Option<StreamExtra>,
    /// Reason of the last fatal error; cleared when the pipeline restarts.
    last_error: Option<String>,
    /// Automatic recovery in progress (see [`RECOVERY_BACKOFF`]).
    recovery: Option<Recovery>,
    /// Bumped on every scheduled retry and on cancel; a retry with another token is stale.
    recovery_token: u64,
    /// Owner of the real capture pipeline (`attach_capture_runner`).
    runner: Option<Box<dyn CaptureRunner>>,
    /// File that receives the config after successful IPC changes. `None`
    /// disables saving (see [`Self::set_config_path`]).
    config_path: Option<PathBuf>,
    /// Video encoder enumeration; replaced in tests.
    list_encoders: fn() -> Vec<EncoderEntry>,
    /// Audio endpoint enumeration; replaced in tests.
    list_audio_devices: fn() -> Vec<AudioDeviceEntry>,
    /// Owner of the global save hotkey (`None` in simulated tests).
    hotkey: Option<Box<dyn HotkeyBinding>>,
    /// Clips saved since start (monotonic).
    clips_saved: u64,
    last_clip: Option<LastClip>,
    last_save_error: Option<String>,
    /// Non-fatal pipeline warning (`PipelineEvent::Warning`); never enters recovery.
    last_warning: Option<String>,
    /// Serializes saves: one runs its write phase at a time (see [`save_shared`]).
    save_gate: Arc<tokio::sync::Mutex<()>>,
}

impl EngineService {
    /// Create a service with a replay buffer sized from the config.
    ///
    /// `output_dir` is the library folder (`clips.db`); new clips go there too
    /// until [`Self::use_output_dir`] picks another folder.
    pub fn new(config: EngineConfig, output_dir: impl AsRef<Path>) -> Result<Self, OtomachiError> {
        config.validate()?;

        let capture_source_id = config.capture_source_id.clone();
        let output_dir = output_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&output_dir).map_err(|e| {
            OtomachiError::Storage(format!(
                "failed to create clip directory {}: {e}",
                output_dir.display()
            ))
        })?;

        remove_stale_parts(&output_dir);

        let db_path = output_dir.join("clips.db");
        let db_path_str = db_path.to_str().ok_or_else(|| {
            OtomachiError::Storage(format!("invalid database path: {}", db_path.display()))
        })?;
        let storage = StorageManager::new(db_path_str)?;

        let capacity = replay_capacity(&config);
        let replay = ReplayBuffer::new(capacity, EvictionPolicy::Fifo)
            .map_err(|e| OtomachiError::Replay(e.to_string()))?;
        let audio_replay = ReplayBuffer::new(audio_capacity(&config), EvictionPolicy::Fifo)
            .map_err(|e| OtomachiError::Replay(e.to_string()))?;

        Ok(Self {
            config,
            state: EngineState::Stopped,
            replay,
            audio_replay,
            storage,
            library_dir: output_dir.clone(),
            output_dir,
            frame_index: 0,
            real_pipeline: false,
            capture_source_id,
            codec_config: None,
            stream_codec: Codec::default(),
            stream_resolution: None,
            last_thumbnail: None,
            audio_config: None,
            encoder: None,
            stream_extra: None,
            last_error: None,
            recovery: None,
            recovery_token: 0,
            runner: None,
            config_path: None,
            list_encoders: real_encoders,
            list_audio_devices: real_audio_devices,
            hotkey: None,
            clips_saved: 0,
            last_clip: None,
            last_save_error: None,
            last_warning: None,
            save_gate: Arc::default(),
        })
    }

    /// Hands the global save hotkey to the service so `UpdateSettings` can change it.
    pub fn set_hotkey_binding(&mut self, binding: Box<dyn HotkeyBinding>) {
        self.hotkey = Some(binding);
    }

    /// Writes new clips to `dir` (`None` = the library folder). Creates the
    /// folder and checks it is writable. Used at startup for the config file's
    /// `output_dir`; the config itself is not changed.
    pub fn use_output_dir(&mut self, dir: Option<&Path>) -> Result<(), OtomachiError> {
        let dir = dir.map_or_else(|| self.library_dir.clone(), Path::to_path_buf);
        prepare_clip_dir(&dir)?;
        self.storage.add_clip_dir(&dir);
        self.output_dir = dir;
        Ok(())
    }

    /// Records that the user turned Instant Replay on or off (persisted by the caller).
    pub fn set_replay_enabled(&mut self, enabled: bool) {
        self.config.replay_enabled = enabled;
    }

    /// Sets the file that receives the config after successful IPC changes
    /// (`Reconfigure`, `SetSource`). `None` disables saving.
    pub fn set_config_path(&mut self, path: Option<PathBuf>) {
        self.config_path = path;
    }

    /// Writes the current config to the configured file, if any.
    ///
    /// Called by the IPC layer after a change was applied. A failed write is
    /// logged and does not affect the request: the change is already live.
    pub fn persist_config(&self) {
        let Some(path) = self.config_path.as_deref() else {
            return;
        };
        match self.config.save(path) {
            Ok(()) => info!(config = %path.display(), "engine config saved"),
            Err(err) => warn!(config = %path.display(), "failed to save engine config: {err}"),
        }
    }

    /// Marks this service as fed by the real capture pipeline for `source_id`.
    ///
    /// Enables real source enumeration, `.mp4` export and the real stream
    /// resolution in clip metadata. Does not start a pipeline by itself; use
    /// [`Self::attach_capture_runner`] for that.
    pub fn set_real_pipeline(&mut self, source_id: &str) {
        self.real_pipeline = true;
        self.capture_source_id = source_id.to_string();
        self.config.capture_source_id = source_id.to_string();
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
        runner.set_encoder(&self.config.video_encoder);
        runner.set_quality_preset(&self.config.quality_preset);
        self.real_pipeline = true;
        self.runner = Some(runner);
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
        let (width, height) = self.stream_resolution.unwrap_or((0, 0));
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
        } else if !self.sources().iter().any(|s| s.id == source_id) {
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
    fn restart_pipeline(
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

    /// A manual restart succeeded: drop pending retries and leave `Recovering`/`Failed`.
    fn cancel_recovery(&mut self) {
        self.recovery_token += 1;
        let resume = self.recovery.take().is_some_and(|r| r.resume_capturing);
        if matches!(self.state, EngineState::Recovering | EngineState::Failed)
            && self.transition(EngineState::Ready).is_ok()
        {
            self.settle_runner(resume);
        }
    }

    /// Ready -> Capturing (runner resumed) or Ready (runner paused, ADR-016).
    fn settle_runner(&mut self, capturing: bool) {
        if capturing && self.transition(EngineState::Capturing).is_ok() {
            if let Some(r) = self.runner.as_mut() {
                r.resume();
            }
        } else if let Some(r) = self.runner.as_mut() {
            r.pause();
        }
    }

    /// Forgets the state of the previous encoded stream and drops its packets.
    fn reset_stream(&mut self) {
        self.replay.clear();
        self.audio_replay.clear();
        self.stream_resolution = None;
        self.codec_config = None;
        self.audio_config = None;
        self.encoder = None;
        self.stream_extra = None;
        self.last_error = None;
        self.last_warning = None;
    }

    /// Current state.
    pub fn state(&self) -> EngineState {
        self.state
    }

    /// Current engine configuration.
    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    /// Directory where clips and `clips.db` are stored.
    pub fn output_dir(&self) -> &Path {
        &self.output_dir
    }

    /// Metadata storage handle.
    pub fn storage(&self) -> &StorageManager {
        &self.storage
    }

    /// Whether a replay session is currently recording into the buffer.
    pub fn is_recording(&self) -> bool {
        self.state == EngineState::Capturing
    }

    /// Snapshot used by `GetEngineStatus`.
    pub fn status(&self) -> EngineStatus {
        let usage = if self.replay.capacity() == 0 {
            0.0
        } else {
            (self.replay.len() as f64 / self.replay.capacity() as f64) * 100.0
        };

        EngineStatus {
            state: self.state.as_str().to_string(),
            fps: self.config.target_fps,
            bitrate_kbps: self.config.target_bitrate_kbps,
            replay_duration_seconds: self.config.replay_duration_seconds,
            buffer_usage_percent: (usage * 10.0).round() / 10.0,
            is_recording: self.is_recording(),
            encoder: self.encoder.as_ref().map(|(name, _)| name.clone()),
            encoder_hardware: self.encoder.as_ref().map(|(_, hw)| *hw),
            last_error: self.last_error.clone(),
            codec: self
                .encoder
                .as_ref()
                .map(|_| self.stream_codec.as_str().to_string()),
            hotkey: self
                .active_hotkey()
                .map_or_else(|| self.config.hotkey_save.clone(), str::to_string),
            hotkey_registered: self.active_hotkey().is_some(),
            clips_saved: self.clips_saved,
            last_clip: self.last_clip.clone(),
            last_save_error: self.last_save_error.clone(),
            warning: self.last_warning.clone(),
            encoder_adapter: self.stream_extra.as_ref().and_then(|s| s.adapter.clone()),
            gpu_path: self.stream_extra.as_ref().map(|s| s.gpu_path),
            capture_target: self.stream_extra.as_ref().and_then(|s| s.target.clone()),
        }
    }

    fn active_hotkey(&self) -> Option<&str> {
        self.hotkey.as_ref().and_then(|h| h.active())
    }

    /// Audio endpoints (outputs and microphones). Empty in simulated mode.
    pub fn audio_devices(&self) -> Vec<AudioDeviceEntry> {
        if self.real_pipeline {
            (self.list_audio_devices)()
        } else {
            Vec::new()
        }
    }

    /// Video encoders offered to the UI, per codec.
    ///
    /// With the real pipeline these are the MFTs on this PC; otherwise (simulated
    /// mode) a fixed H.264 entry, like the placeholder sources.
    pub fn encoders(&self) -> Vec<EncoderEntry> {
        if self.real_pipeline {
            (self.list_encoders)()
        } else {
            vec![EncoderEntry {
                codec: Codec::H264.as_str().to_string(),
                name: "Simulated H.264 encoder".to_string(),
                hardware: false,
                vendor: "Software".to_string(),
                id: "software:h264".to_string(),
                adapter: String::new(),
            }]
        }
    }

    /// Configuration in the shape expected by the IPC protocol.
    pub fn ipc_config(&self) -> otomachi_ipc::EngineConfig {
        otomachi_ipc::EngineConfig {
            target_fps: self.config.target_fps,
            target_bitrate_kbps: self.config.target_bitrate_kbps,
            replay_duration_seconds: self.config.replay_duration_seconds,
            output_path: self.output_dir.to_string_lossy().into_owned(),
            capture_source_id: self.capture_source_id.clone(),
            video_codec: self.config.video_codec.as_str().to_string(),
            video_encoder: self.config.video_encoder.clone(),
            hotkey: self.config.hotkey_save.clone(),
            replay_enabled: self.config.replay_enabled,
            system_audio_enabled: self.config.system_audio_enabled,
            mic_enabled: self.config.mic_enabled,
            mic_device_id: self.config.mic_device_id.clone(),
            output_resolution: self.config.output_resolution.as_str().to_string(),
            quality_preset: self.config.quality_preset.clone(),
        }
    }

    /// Capture sources exposed to the UI.
    ///
    /// With the real pipeline on Windows these are the actual monitors and
    /// windows; otherwise (simulated mode) placeholders with the same shape.
    pub fn sources(&self) -> Vec<CaptureSourceInfo> {
        #[cfg(windows)]
        if self.real_pipeline {
            match crate::pipeline::real_sources() {
                Ok(list) => return list,
                Err(err) => warn!("source enumeration failed, using placeholders: {err}"),
            }
        }
        vec![
            CaptureSourceInfo {
                id: "monitor:0".to_string(),
                name: "Primary Display".to_string(),
                kind: SourceKind::Monitor,
                resolution: Some((1920, 1080)),
            },
            CaptureSourceInfo {
                id: "window:desktop".to_string(),
                name: "Desktop".to_string(),
                kind: SourceKind::Window,
                resolution: Some((1920, 1080)),
            },
            CaptureSourceInfo {
                id: "application:otomachiclips".to_string(),
                name: "OtomachiClips (self-test)".to_string(),
                kind: SourceKind::Application,
                resolution: None,
            },
        ]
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
        if let Some(runner) = self.runner.as_mut() {
            // The pipeline restarts its pts clocks on resume; pre-pause packets
            // would mix two timelines in one clip.
            self.replay.clear();
            self.audio_replay.clear();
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
    }

    /// Apply an event produced by the real capture/encode pipeline.
    ///
    /// Packets are appended only while recording. With a runner attached,
    /// `Fatal` starts an automatic recovery (ADR-020) and the returned
    /// [`RecoveryRetry`] must be honoured by the caller; otherwise it moves the
    /// engine to `Failed`.
    pub fn handle_pipeline_event(&mut self, event: PipelineEvent) -> Option<RecoveryRetry> {
        match event {
            PipelineEvent::Stream(info) => {
                let resolution = (info.width, info.height);
                if self.stream_resolution.is_some_and(|r| r != resolution) {
                    warn!(
                        ?resolution,
                        "stream resolution changed; clearing replay buffer"
                    );
                    self.replay.clear();
                    self.audio_replay.clear();
                } else if self.codec_config.is_some()
                    && info.codec_config.is_some()
                    && self.codec_config != info.codec_config
                {
                    // A clip carries one SPS/PPS: packets of the old encoder
                    // (e.g. NVENC SDK replaced by the MFT after a GPU failure)
                    // would not decode with the new one.
                    warn!(
                        backend = %info.backend,
                        "encoder parameters changed; clearing replay buffer"
                    );
                    self.replay.clear();
                    self.audio_replay.clear();
                }
                info!(
                    width = info.width,
                    height = info.height,
                    backend = %info.backend,
                    hardware = info.hardware,
                    codec_config_bytes = info.codec_config.as_ref().map_or(0, Vec::len),
                    "encoded stream started"
                );
                self.stream_resolution = Some(resolution);
                self.codec_config = info.codec_config;
                self.stream_codec = info.codec;
                self.encoder = Some((info.backend, info.hardware));
                self.stream_extra = Some(StreamExtra {
                    adapter: info.adapter,
                    gpu_path: info.gpu_path,
                    target: info.target,
                });
                if self.state == EngineState::Recovering
                    && self.recovery.as_ref().is_some_and(|r| r.awaiting_stream)
                {
                    self.finish_recovery();
                }
            }
            PipelineEvent::Packet(packet) => {
                if !self.is_recording() {
                    return None;
                }
                let packet = CompressedPacket::new(
                    Instant::now(),
                    packet.pts_ns,
                    packet.duration,
                    packet.data,
                    packet.is_keyframe,
                );
                if let Err(err) = self.replay.append(packet) {
                    warn!("replay buffer append failed: {err}");
                    return None;
                }
            }
            PipelineEvent::AudioStream(info) => {
                info!(
                    sample_rate = info.sample_rate,
                    channels = info.channels,
                    "audio stream started"
                );
                self.audio_config = Some(AudioTrackConfig {
                    sample_rate: info.sample_rate,
                    channels: info.channels,
                    audio_specific_config: info.audio_specific_config,
                    average_bitrate: info.average_bitrate,
                });
            }
            PipelineEvent::Audio(packet) => {
                if !self.is_recording() {
                    return None;
                }
                // AAC frames are all sync samples. Their pts is on the video timeline,
                // so the clip window is chosen by pts (see `audio_window`).
                let packet = CompressedPacket::new(
                    Instant::now(),
                    packet.pts_ns,
                    packet.duration,
                    packet.data,
                    true,
                );
                if let Err(err) = self.audio_replay.append(packet) {
                    warn!("audio replay append failed: {err}");
                }
            }
            PipelineEvent::Thumbnail(thumb) => self.last_thumbnail = Some(thumb),
            PipelineEvent::Warning(message) => {
                warn!(%message, "pipeline warning");
                self.last_warning = Some(message);
            }
            PipelineEvent::Fatal(message) => return self.on_fatal(&message),
        }
        None
    }

    /// Fatal pipeline error: start (or continue) the automatic recovery.
    fn on_fatal(&mut self, reason: &str) -> Option<RecoveryRetry> {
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
    fn schedule_retry(&mut self, reason: &str) -> Option<RecoveryRetry> {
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
        warn!(
            attempt = attempts + 1,
            delay_s = delay.as_secs(),
            reason,
            "capture failed; scheduling recovery"
        );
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
    fn finish_recovery(&mut self) {
        let resume = self.recovery.take().is_some_and(|r| r.resume_capturing);
        self.last_error = None;
        if self.transition(EngineState::Ready).is_ok() {
            self.settle_runner(resume);
        }
        info!("capture recovered");
    }

    /// Audio frames for a clip whose video is `video` (keyframe-trimmed, in pts
    /// order): the frames whose pts lies in `[first pts, last pts + duration)`.
    ///
    /// Empty when there is no audio stream or no video. The window is taken by
    /// pts, not by arrival time, so the audio is cut at exactly the video range.
    fn audio_window(&self, video: &[CompressedPacket]) -> Vec<CompressedPacket> {
        if self.audio_config.is_none() {
            return Vec::new();
        }
        let (Some(first), Some(last)) = (video.first(), video.last()) else {
            return Vec::new();
        };
        let start = first.pts;
        let end = last
            .pts
            .saturating_add(i64::try_from(last.duration.as_nanos()).unwrap_or(i64::MAX));
        (0..self.audio_replay.len())
            .filter_map(|i| self.audio_replay.get(i))
            .filter(|p| p.pts >= start && p.pts < end)
            .cloned()
            .collect()
    }

    /// Video and audio of one clip, ending together. The audio path lags the
    /// video by the AAC encoder latency, so at save time the newest audio ends
    /// tens of ms before the newest video: the video tail past the last audio
    /// frame is dropped (to half a video frame) instead of leaving the audio
    /// short. Without audio the video is returned whole.
    fn av_window<'a>(
        &self,
        video: &'a [CompressedPacket],
    ) -> (&'a [CompressedPacket], Vec<CompressedPacket>) {
        let audio = self.audio_window(video);
        let Some(last) = audio.last() else {
            return (video, audio);
        };
        let nanos = |d: Duration| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX);
        let audio_end = last.pts.saturating_add(nanos(last.duration));
        let keep = video
            .iter()
            .take_while(|p| p.pts.saturating_add(nanos(p.duration) / 2) <= audio_end)
            .count()
            .max(1);
        let video = &video[..keep];
        let audio = self.audio_window(video);
        (video, audio)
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

    /// Save the last `duration_seconds` of the buffer and register it in the
    /// library. Real pipeline: writes `.clip` + `.mp4` and returns the `.mp4`
    /// path. Simulated: writes only the `.clip`. Counts as a `"ui"` save.
    pub async fn save_replay(
        &mut self,
        name: &str,
        duration_seconds: u32,
    ) -> Result<SavedClip, OtomachiError> {
        self.save_replay_from(name, duration_seconds, "ui").await
    }

    /// Configured replay duration: what a quick save asks for.
    pub fn save_seconds(&self) -> u32 {
        self.config.replay_duration_seconds
    }

    /// Hotkey / tray / UI quick save: the full configured replay duration.
    pub async fn save_quick(&mut self, source: &str) -> Result<SavedClip, OtomachiError> {
        let seconds = self.config.replay_duration_seconds;
        self.save_replay_from(source, seconds, source).await
    }

    /// [`Self::save_replay`] that also updates `clips_saved`, `last_clip` and
    /// `last_save_error` for the status. `source` is `"hotkey"`, `"tray"` or
    /// `"ui"`; anything else counts as `"ui"`. Holds `&mut self` for the whole
    /// save; shared callers use [`save_shared`] so capture keeps appending.
    pub async fn save_replay_from(
        &mut self,
        name: &str,
        duration_seconds: u32,
        source: &str,
    ) -> Result<SavedClip, OtomachiError> {
        let job = self.prepare_save(name, duration_seconds, source)?;
        let outcome = job.write().await;
        self.finish_save(outcome)
    }

    /// Phase 1 of a save (needs the service): validates, snapshots the buffers
    /// and copies everything the write needs, so [`SaveJob::write`] runs
    /// without the service. Enters `Saving`; on error the state is already
    /// restored and the failure recorded.
    pub fn prepare_save(
        &mut self,
        name: &str,
        duration_seconds: u32,
        source: &str,
    ) -> Result<SaveJob, OtomachiError> {
        let was_capturing = self.is_recording();
        if was_capturing {
            self.transition(EngineState::Saving)?;
        }
        match self.build_save_job(name, duration_seconds, was_capturing, source) {
            Ok(job) => Ok(job),
            Err(err) => {
                self.settle_save(was_capturing, source, Err(&err));
                Err(err)
            }
        }
    }

    /// Phase 3 of a save (needs the service): leaves `Saving` and records the
    /// result for the status.
    pub fn finish_save(&mut self, outcome: SaveOutcome) -> Result<SavedClip, OtomachiError> {
        self.settle_save(
            outcome.was_capturing,
            &outcome.source,
            outcome.result.as_ref(),
        );
        outcome.result
    }

    fn settle_save(
        &mut self,
        was_capturing: bool,
        source: &str,
        result: Result<&SavedClip, &OtomachiError>,
    ) {
        // A stop/start during the write already moved the state out of `Saving`.
        if was_capturing && self.state == EngineState::Saving {
            let _ = self.transition(EngineState::Capturing);
        }
        match result {
            Ok(saved) => {
                let source = match source {
                    "hotkey" | "tray" => source,
                    _ => "ui",
                };
                self.clips_saved += 1;
                self.last_clip = Some(LastClip {
                    id: saved.id.clone(),
                    path: saved.path.to_string_lossy().into_owned(),
                    duration_seconds: saved.duration_seconds,
                    source: source.to_string(),
                });
                self.last_save_error = None;
            }
            Err(err) => {
                warn!("replay save failed: {err}");
                self.last_save_error = Some(err.to_string());
            }
        }
    }

    fn build_save_job(
        &self,
        name: &str,
        duration_seconds: u32,
        was_capturing: bool,
        source: &str,
    ) -> Result<SaveJob, OtomachiError> {
        if self.replay.is_empty() {
            return Err(OtomachiError::Replay(
                "replay buffer is empty; start a capture session first".to_string(),
            ));
        }

        let requested = duration_seconds.clamp(1, self.config.replay_duration_seconds);
        let end = Timestamp::now();
        let start = end.saturating_sub(Timestamp::from_nanos(u64::from(requested) * 1_000_000_000));

        // Start one keyframe interval early: the clip begins at the last keyframe
        // at or before `start` and an edit list hides the lead-in (ADR-008).
        let early = start.saturating_sub(Timestamp::from_nanos(KEYFRAME_LOOKBACK_NS));
        let export = self
            .replay
            .snapshot(early, end)
            .map_err(|e| OtomachiError::Replay(e.to_string()))?;

        let created_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or_default();
        let safe_name = sanitize_name(name);
        let file_name = format!("{created_ns}_{safe_name}.clip");
        let file_path = self.output_dir.join(&file_name);

        // ADR-008: a clip must start at a keyframe.
        let start_idx = export
            .packets
            .iter()
            .position(|p| p.timestamp >= start)
            .unwrap_or(export.packets.len().saturating_sub(1));
        let (packets, lead) = cut_at_keyframe(export.packets, start_idx);
        if packets.is_empty() {
            return Err(OtomachiError::Replay(
                "no keyframe in the requested range yet; try again in a moment".to_string(),
            ));
        }

        let codec_config = self.codec_config.clone().unwrap_or_default();
        // Fail before writing anything when the volume cannot hold the clip:
        // the `.clip` and the `.mp4` are written back to back.
        let video_bytes: u64 = packets
            .iter()
            .map(|p| p.data.len() as u64 + CLIP_PACKET_OVERHEAD)
            .sum();
        let copies = if self.real_pipeline { 2 } else { 1 };
        ensure_clip_space(&self.output_dir, required_clip_bytes(video_bytes, copies))?;

        // The playable export is MP4 (same stem). Simulated packets are not
        // decodable H.264, so that mode has no MP4 and keeps the `.clip`.
        let mut kept = packets.len();
        let mut preroll_ns = 0i64;
        let mp4 = if self.real_pipeline {
            let Some((width, height)) = self.stream_resolution else {
                return Err(OtomachiError::Media(
                    "stream resolution unknown; cannot write MP4".into(),
                ));
            };
            let (mp4_video, audio) = self.av_window(&packets);
            kept = mp4_video.len();
            preroll_ns = clip_preroll_ns(
                &packets[..kept],
                lead.min(kept - 1),
                i64::from(requested) * 1_000_000_000,
            );
            // Video-only clip when audio is absent or produced no frames in the window.
            let track = self.audio_config.clone().filter(|_| !audio.is_empty());
            if track.is_none() && self.audio_config.is_some() {
                warn!("no audio frames in the clip window; writing a video-only MP4");
            }
            Some(Mp4Plan {
                width,
                height,
                codec: self.stream_codec,
                audio: track.map(|config| (config, audio)),
            })
        } else {
            None
        };

        let resolution = self.stream_resolution.map_or_else(
            || self.config.encoding_resolution.clone(),
            |(w, h)| format!("{w}x{h}"),
        );

        Ok(SaveJob {
            was_capturing,
            source: source.to_string(),
            created_ns,
            file_path,
            packets,
            lead,
            kept,
            preroll_ns,
            codec_config,
            mp4,
            thumbnail: self.last_thumbnail.clone(),
            resolution,
            fps: self.config.target_fps,
            bitrate_kbps: self.config.target_bitrate_kbps,
            quality_preset: self.config.quality_preset.clone(),
            storage: self.storage.clone(),
        })
    }

    /// Apply new FPS/bitrate/codec settings at runtime (the old `Reconfigure`
    /// message). Same code path as [`Self::update_settings`], with the legacy
    /// fps range (1..=240) instead of the UI's 30/60.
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

    fn invalid(field: &'static str, reason: impl Into<String>) -> OtomachiError {
        OtomachiError::Config(ConfigError::InvalidField {
            field,
            reason: reason.into(),
        })
    }

    /// Validates `patch` against the current config. Returns the config that
    /// would result and the hotkey to register (if any). No side effects.
    fn plan_settings(
        &self,
        patch: &SettingsPatch,
        strict_fps: bool,
    ) -> Result<(EngineConfig, Option<String>), OtomachiError> {
        let mut next = self.config.clone();

        if let Some(seconds) = patch.replay_duration_seconds {
            if !(5..=60).contains(&seconds) {
                return Err(Self::invalid(
                    "replay_duration_seconds",
                    format!("must be between 5 and 60 seconds, got {seconds}"),
                ));
            }
            next.replay_duration_seconds = seconds;
        }

        // A preset sets fps and bitrate; explicit values in the same patch win.
        if let Some(name) = &patch.quality_preset {
            let preset = normalize_quality_preset(name).ok_or_else(|| {
                Self::invalid(
                    "quality_preset",
                    format!(
                        "unknown preset \"{name}\" (expected rendimiento, equilibrado, alta or personalizado)"
                    ),
                )
            })?;
            next.quality_preset = preset.to_string();
            if let Some((fps, bitrate)) = preset_params(preset) {
                next.target_fps = fps;
                next.target_bitrate_kbps = bitrate;
            }
        }
        if let Some(fps) = patch.fps {
            let valid = if strict_fps {
                matches!(fps, 30 | 60 | 120)
            } else {
                (1..=240).contains(&fps)
            };
            if !valid {
                let expected = if strict_fps {
                    "30, 60 or 120"
                } else {
                    "between 1 and 240"
                };
                return Err(Self::invalid(
                    "fps",
                    format!("must be {expected}, got {fps}"),
                ));
            }
            next.target_fps = fps;
        }
        if let Some(bitrate) = patch.bitrate_kbps {
            if !(1000..=MAX_BITRATE_KBPS).contains(&bitrate) {
                return Err(Self::invalid(
                    "bitrate_kbps",
                    format!("must be between 1000 and {MAX_BITRATE_KBPS} kbps, got {bitrate}"),
                ));
            }
            next.target_bitrate_kbps = bitrate;
        }
        // Manual fps/bitrate that no longer match the preset make it "personalizado".
        let touched =
            patch.quality_preset.is_some() || patch.fps.is_some() || patch.bitrate_kbps.is_some();
        if touched
            && let Some((fps, bitrate)) = preset_params(&next.quality_preset)
            && (next.target_fps, next.target_bitrate_kbps) != (fps, bitrate)
        {
            next.quality_preset = "personalizado".to_string();
        }

        if let Some(name) = &patch.codec {
            let codec = Codec::parse(name).ok_or_else(|| {
                OtomachiError::Unsupported(format!(
                    "codec: unknown video codec \"{name}\" (expected h264, hevc or av1)"
                ))
            })?;
            // Only H.264 has a CPU fallback; the others need a hardware MFT.
            if codec != self.config.video_codec
                && codec != Codec::H264
                && !self
                    .encoders()
                    .iter()
                    .any(|e| e.hardware && e.codec == codec.as_str())
            {
                return Err(OtomachiError::Unsupported(format!(
                    "codec: no hardware {} encoder on this PC",
                    codec.as_str()
                )));
            }
            next.video_codec = codec;
            // A codec picked on its own leaves any encoder of another codec.
            if patch.encoder.is_none()
                && EncoderId::parse(&next.video_encoder).is_some_and(|e| e.codec != codec)
            {
                next.video_encoder = "auto".to_string();
            }
        }

        if let Some(id) = &patch.encoder {
            let id = id.trim();
            if id == "auto" {
                next.video_encoder = "auto".to_string();
            } else {
                let parsed = EncoderId::parse(id).ok_or_else(|| {
                    Self::invalid("encoder", format!("unknown encoder id \"{id}\""))
                })?;
                if id != self.config.video_encoder && !self.encoders().iter().any(|e| e.id == id) {
                    return Err(Self::invalid(
                        "encoder",
                        format!("encoder \"{id}\" is not available on this PC"),
                    ));
                }
                next.video_encoder = id.to_string();
                next.video_codec = parsed.codec;
            }
        }

        if let Some(name) = &patch.output_resolution {
            next.output_resolution = OutputResolution::parse(name).ok_or_else(|| {
                Self::invalid(
                    "output_resolution",
                    format!("unknown resolution \"{name}\" (expected native, 1080p or 720p)"),
                )
            })?;
        }

        let hotkey = match &patch.hotkey {
            Some(text) => {
                let text = text.trim();
                parse_combo(text).map_err(|e| Self::invalid("hotkey", e.to_string()))?;
                next.hotkey_save = text.to_string();
                Some(text.to_string())
            }
            None => None,
        };

        if let Some(on) = patch.replay_enabled {
            if on != self.config.replay_enabled
                && matches!(self.state, EngineState::Initializing | EngineState::Failed)
            {
                return Err(Self::invalid(
                    "replay_enabled",
                    format!("cannot change while the engine is {}", self.state.as_str()),
                ));
            }
            next.replay_enabled = on;
        }

        if let Some(text) = &patch.output_dir {
            next.output_dir =
                parse_output_dir(text).map_err(|reason| Self::invalid("output_dir", reason))?;
        }

        if let Some(on) = patch.system_audio_enabled {
            next.system_audio_enabled = on;
        }
        if let Some(on) = patch.mic_enabled {
            next.mic_enabled = on;
        }
        if let Some(id) = &patch.mic_device_id {
            let id = id.trim();
            if id.len() > 512 || id.chars().any(char::is_control) {
                return Err(Self::invalid("mic_device_id", "not a valid endpoint id"));
            }
            if id.is_empty() {
                next.mic_device_id = None;
            } else {
                // Real devices: the id must be a current microphone (the list is empty when unknown).
                if self.real_pipeline {
                    let devices = (self.list_audio_devices)();
                    if devices.iter().any(|d| d.kind == "capture")
                        && !devices.iter().any(|d| d.kind == "capture" && d.id == id)
                    {
                        return Err(Self::invalid("mic_device_id", "unknown microphone"));
                    }
                }
                next.mic_device_id = Some(id.to_string());
            }
        }

        next.validate()?;
        Ok((next, hotkey))
    }

    fn apply_settings(
        &mut self,
        patch: &SettingsPatch,
        strict_fps: bool,
    ) -> Result<(), OtomachiError> {
        let (next, hotkey) = self.plan_settings(patch, strict_fps)?;
        let old = &self.config;

        let restart = next.target_fps != old.target_fps
            || next.target_bitrate_kbps != old.target_bitrate_kbps
            || next.video_codec != old.video_codec
            || next.video_encoder != old.video_encoder
            || next.output_resolution != old.output_resolution
            || next.system_audio_enabled != old.system_audio_enabled
            || next.mic_enabled != old.mic_enabled
            || (next.mic_enabled && next.mic_device_id != old.mic_device_id);
        let audio_changed = next.system_audio_enabled != old.system_audio_enabled;
        let old_audio = old.system_audio_enabled;
        let old_mic = (old.mic_enabled, old.mic_device_id.clone());
        let old_resolution = old.output_resolution;
        let old_encoder = old.video_encoder.clone();
        let old_quality = old.quality_preset.clone();
        let new_dir = next
            .output_dir
            .clone()
            .unwrap_or_else(|| self.library_dir.clone());
        let replay_enabled_changed = next.replay_enabled != old.replay_enabled;

        // Everything that can fail without touching the running engine goes first.
        let buffers = if next.replay_duration_seconds != old.replay_duration_seconds
            || next.target_fps != old.target_fps
        {
            let new_buffer = |capacity| {
                ReplayBuffer::new(capacity, EvictionPolicy::Fifo)
                    .map_err(|e| OtomachiError::Replay(e.to_string()))
            };
            Some((
                new_buffer(replay_capacity(&next))?,
                new_buffer(audio_capacity(&next))?,
            ))
        } else {
            None
        };
        if new_dir != self.output_dir {
            prepare_clip_dir(&new_dir)?;
        }

        // Hotkey before the restart: a taken combo must change nothing. The
        // previous combo is re-registered if the restart then fails.
        let previous_hotkey = self.active_hotkey().map(str::to_string);
        if let (Some(combo), Some(binding)) = (&hotkey, self.hotkey.as_mut()) {
            binding.rebind(combo).map_err(|e| match e {
                HotkeyError::Register { .. } => OtomachiError::Config(ConfigError::HotkeyInUse),
                other => Self::invalid("hotkey", other.to_string()),
            })?;
        }

        let was_capturing = self.is_recording();
        if restart {
            let rollback = |service: &mut Self| {
                if let Some(runner) = service.runner.as_mut() {
                    runner.set_audio(old_audio);
                    runner.set_mic(old_mic.0, old_mic.1.clone());
                    runner.set_resolution(old_resolution);
                    runner.set_encoder(&old_encoder);
                    runner.set_quality_preset(&old_quality);
                }
                // shortcut: if no hotkey was registered before, the new one stays registered.
                if let (Some(prev), Some(binding)) = (&previous_hotkey, service.hotkey.as_mut()) {
                    let _ = binding.rebind(prev);
                }
            };
            if was_capturing && let Err(err) = self.transition(EngineState::Reconfiguring) {
                rollback(self);
                return Err(err);
            }
            if audio_changed && let Some(runner) = self.runner.as_mut() {
                runner.set_audio(next.system_audio_enabled);
            }
            if let Some(runner) = self.runner.as_mut() {
                runner.set_mic(next.mic_enabled, next.mic_device_id.clone());
                runner.set_resolution(next.output_resolution);
                runner.set_encoder(&next.video_encoder);
                runner.set_quality_preset(&next.quality_preset);
            }
            let source_id = self.capture_source_id.clone();
            match self.restart_pipeline(
                &source_id,
                next.target_fps,
                next.target_bitrate_kbps,
                next.video_codec,
            ) {
                Ok(restarted) => {
                    if restarted {
                        self.cancel_recovery();
                        self.reset_stream();
                    }
                }
                Err(err) => {
                    rollback(self);
                    if was_capturing {
                        self.transition(EngineState::Capturing)?;
                    }
                    return Err(err);
                }
            }
            if was_capturing {
                self.transition(EngineState::Capturing)?;
            }
        }

        // Commit.
        self.config = next;
        if let Some((replay, audio_replay)) = buffers {
            self.replay = replay;
            self.audio_replay = audio_replay;
        }
        if new_dir != self.output_dir {
            self.storage.add_clip_dir(&new_dir);
            self.output_dir = new_dir;
        }
        if replay_enabled_changed {
            if self.config.replay_enabled {
                self.start_replay()?;
            } else {
                self.stop_capture()?;
            }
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

    fn transition(&mut self, target: EngineState) -> Result<(), OtomachiError> {
        self.state.try_transition(target)?;
        self.state = target;
        Ok(())
    }
}

/// MP4 half of a [`SaveJob`] (real pipeline only).
struct Mp4Plan {
    width: u32,
    height: u32,
    codec: Codec,
    /// AAC track and its frames; `None` writes a video-only MP4.
    audio: Option<(AudioTrackConfig, Vec<CompressedPacket>)>,
}

/// A save detached from the service: owns copies of everything the disk and
/// SQLite work needs, so it runs without the service lock (see [`save_shared`]).
pub struct SaveJob {
    was_capturing: bool,
    source: String,
    created_ns: u64,
    file_path: PathBuf,
    packets: Vec<CompressedPacket>,
    lead: usize,
    /// Video packets that go into the clip (the audio-aligned prefix of `packets`).
    kept: usize,
    preroll_ns: i64,
    codec_config: Vec<u8>,
    mp4: Option<Mp4Plan>,
    thumbnail: Option<crate::thumbnail::Thumbnail>,
    resolution: String,
    fps: u32,
    bitrate_kbps: u32,
    quality_preset: String,
    storage: StorageManager,
}

/// Result of [`SaveJob::write`], handed back to [`EngineService::finish_save`].
pub struct SaveOutcome {
    was_capturing: bool,
    source: String,
    result: Result<SavedClip, OtomachiError>,
}

impl SaveJob {
    /// Phase 2: writes `.clip`, `.mp4`, thumbnail and the SQLite row. Needs no
    /// service. On error nothing is left on disk.
    pub async fn write(self) -> SaveOutcome {
        let (was_capturing, source) = (self.was_capturing, self.source.clone());
        let result = self.write_all().await;
        SaveOutcome {
            was_capturing,
            source,
            result,
        }
    }

    async fn write_all(self) -> Result<SavedClip, OtomachiError> {
        let job = Arc::new(self);
        let worker = Arc::clone(&job);
        let media_path = tokio::task::spawn_blocking(move || worker.write_files())
            .await
            .map_err(|e| OtomachiError::Storage(format!("save task failed: {e}")))??;

        let kept = job.kept;
        let packets = &job.packets;
        let metadata = ClipMetadata {
            id: format!("{:x}", job.created_ns),
            // The presented clip: the lead-in before `start` is not part of it.
            start_timestamp: packets
                .get(job.lead.min(kept - 1))
                .map_or(0, |p| p.timestamp.as_nanos()),
            end_timestamp: packets[..kept].last().map_or(0, |p| p.timestamp.as_nanos()),
            file_path: media_path.to_string_lossy().into_owned(),
            resolution: job.resolution.clone(),
            fps: job.fps,
            bitrate_kbps: job.bitrate_kbps,
            quality_preset: job.quality_preset.clone(),
            created_at: job.created_ns,
        };

        if let Err(err) = job.storage.save_clip(metadata.clone()).await {
            remove_quiet(&job.file_path);
            remove_quiet(&media_path);
            remove_quiet(&crate::thumbnail::thumbnail_path(&media_path));
            return Err(err);
        }
        info!(
            clip = %metadata.id,
            packets = packets.len(),
            path = %media_path.display(),
            "replay saved"
        );

        let span_ns = packets[..kept].last().map_or(0, |last| {
            last.pts
                .saturating_add(i64::try_from(last.duration.as_nanos()).unwrap_or(i64::MAX))
                .saturating_sub(packets[0].pts)
                .saturating_sub(job.preroll_ns)
        });

        Ok(SavedClip {
            id: metadata.id,
            path: media_path,
            packet_count: packets.len(),
            duration_seconds: span_ns.max(0) as f64 / 1e9,
        })
    }

    /// Blocking disk work; returns the media path (`.mp4`, or the `.clip` when
    /// simulated).
    fn write_files(&self) -> Result<PathBuf, OtomachiError> {
        write_clip_file(&self.file_path, &self.packets, &self.codec_config)?;

        let media_path = match &self.mp4 {
            Some(plan) => {
                let mp4_path = self.file_path.with_extension("mp4");
                if let Err(err) = write_mp4_file(
                    &mp4_path,
                    plan.width,
                    plan.height,
                    plan.codec,
                    &self.codec_config,
                    &self.packets[..self.kept],
                    self.preroll_ns,
                    plan.audio
                        .as_ref()
                        .map(|(config, frames)| (config, frames.as_slice())),
                ) {
                    remove_quiet(&self.file_path); // no orphaned `.clip` without an MP4
                    return Err(err);
                }
                mp4_path
            }
            None => self.file_path.clone(),
        };

        // Best effort: a missing thumbnail never fails the save (the UI shows a glyph).
        if let Some(thumb) = &self.thumbnail
            && let Err(e) = crate::thumbnail::write_thumbnail(
                &crate::thumbnail::thumbnail_path(&media_path),
                thumb,
            )
        {
            warn!("cannot write the clip thumbnail: {e}");
        }
        Ok(media_path)
    }
}

/// Save without holding the service lock while writing: the lock is taken for
/// [`EngineService::prepare_save`] and [`EngineService::finish_save`] only, so
/// the pipeline keeps appending packets during the disk and SQLite work.
/// Concurrent saves run one after another (as when the lock covered it all).
pub async fn save_shared(
    service: &tokio::sync::Mutex<EngineService>,
    name: &str,
    duration_seconds: u32,
    source: &str,
) -> Result<SavedClip, OtomachiError> {
    let gate = service.lock().await.save_gate.clone();
    let _turn = gate.lock_owned().await;
    let job = service
        .lock()
        .await
        .prepare_save(name, duration_seconds, source)?;
    let outcome = job.write().await;
    service.lock().await.finish_save(outcome)
}

/// Every video encoder MFT on this PC, for all codecs. A codec whose
/// enumeration fails is skipped (logged).
#[cfg(windows)]
fn real_encoders() -> Vec<EncoderEntry> {
    let mut out = Vec::new();
    for codec in [Codec::H264, Codec::Hevc, Codec::Av1] {
        match otomachi_encoder_win::list_video_encoders(codec) {
            Ok(list) => out.extend(list.into_iter().map(|e| EncoderEntry {
                codec: codec.as_str().to_string(),
                id: e.id(codec).unwrap_or_default(),
                adapter: e.adapter_name.clone().unwrap_or_default(),
                name: e.name,
                hardware: e.hardware,
                vendor: format!("{:?}", e.vendor),
            })),
            Err(err) => warn!(codec = codec.as_str(), "encoder enumeration failed: {err}"),
        }
    }
    out
}

#[cfg(not(windows))]
fn real_encoders() -> Vec<EncoderEntry> {
    Vec::new()
}

/// Creates `dir` if needed and proves a file can be written there.
fn prepare_clip_dir(dir: &Path) -> Result<(), OtomachiError> {
    let fail = |e: std::io::Error| {
        OtomachiError::Config(ConfigError::InvalidField {
            field: "output_dir",
            reason: format!("{} is not writable: {e}", dir.display()),
        })
    };
    std::fs::create_dir_all(dir).map_err(fail)?;
    let probe = dir.join(".otomachi-write-test");
    std::fs::write(&probe, b"").map_err(fail)?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

/// Bytes a packet adds to the `.clip` container besides its data
/// (`pts` + `duration` + `is_keyframe` + length).
const CLIP_PACKET_OVERHEAD: u64 = 21;

/// Free bytes a clip needs beyond the encoded packets: MP4 boxes, the AAC
/// track and a floor that keeps the volume from filling up completely.
const CLIP_SPACE_MARGIN: u64 = 200 * 1024 * 1024;

/// Bytes to keep free for a clip whose packets add up to `video_bytes` and
/// that is written `copies` times (`.clip` + `.mp4` in the real pipeline).
fn required_clip_bytes(video_bytes: u64, copies: u64) -> u64 {
    video_bytes
        .saturating_mul(copies)
        .saturating_add(CLIP_SPACE_MARGIN)
}

/// Fails with a clear message when `dir` has less than `needed` free bytes.
///
/// An unknown free space (other platforms, unreadable volume) never blocks a
/// save: the write itself still reports a full disk through `storage_err`.
fn ensure_clip_space(dir: &Path, needed: u64) -> Result<(), OtomachiError> {
    check_free_space(dir, needed, otomachi_storage::free_space_bytes(dir))
}

/// [`ensure_clip_space`] with the free bytes given (injectable for tests).
fn check_free_space(dir: &Path, needed: u64, free: Option<u64>) -> Result<(), OtomachiError> {
    const MIB: u64 = 1024 * 1024;
    let Some(free) = free else {
        return Ok(());
    };
    if free < needed {
        return Err(OtomachiError::Storage(format!(
            "No hay espacio en disco: faltan {} MB en {}",
            (needed - free).div_ceil(MIB),
            dir.display()
        )));
    }
    Ok(())
}

/// Validates the text of `output_dir`: `""` means "library folder" (`None`);
/// otherwise an absolute folder path that exists or can be created.
fn parse_output_dir(text: &str) -> Result<Option<PathBuf>, String> {
    use std::path::Component;

    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let path = PathBuf::from(text);
    if !path.is_absolute() {
        return Err("must be an absolute path".into());
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("must not contain '..'".into());
    }
    if path.parent().is_none() {
        return Err("must be a folder, not a drive root".into());
    }
    match path.metadata() {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err("is a file, not a folder".into()),
        Err(_) => {
            // Creatable: the closest existing ancestor must be a folder.
            if !path
                .ancestors()
                .find(|a| a.exists())
                .is_some_and(Path::is_dir)
            {
                return Err("cannot be created".into());
            }
        }
    }
    Ok(Some(path))
}

/// Audio endpoints on this PC (Windows only).
#[cfg(windows)]
fn real_audio_devices() -> Vec<AudioDeviceEntry> {
    use otomachi_audio::DeviceKind;

    let mut out = Vec::new();
    for (kind, label) in [
        (DeviceKind::Render, "render"),
        (DeviceKind::Capture, "capture"),
    ] {
        match otomachi_audio::list_devices(kind) {
            Ok(list) => out.extend(list.into_iter().map(|d| AudioDeviceEntry {
                id: d.id,
                name: d.name,
                is_default: d.is_default,
                kind: label.to_string(),
            })),
            Err(err) => warn!(kind = label, "audio device enumeration failed: {err}"),
        }
    }
    out
}

#[cfg(not(windows))]
fn real_audio_devices() -> Vec<AudioDeviceEntry> {
    Vec::new()
}

fn replay_capacity(config: &EngineConfig) -> usize {
    // At least a few seconds of packets even for tiny test configs.
    // One keyframe interval (1 s) more than the replay window: a full-length
    // clip still finds the keyframe before its start.
    (config.replay_duration_seconds as usize + 1)
        .saturating_mul(config.target_fps as usize)
        .max(30)
}

/// Audio ring capacity: the replay window at the AAC frame rate, plus headroom.
fn audio_capacity(config: &EngineConfig) -> usize {
    (config.replay_duration_seconds as usize)
        .saturating_mul(AAC_FRAMES_PER_SECOND_MAX)
        .saturating_add(AAC_FRAMES_PER_SECOND_MAX + 64) // + the lead-in GOP
}

fn sanitize_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "clip".to_string()
    } else {
        trimmed.chars().take(64).collect()
    }
}

/// `.clip` container magic. Keeps the legacy CLIPCORE name on purpose so old clips stay readable.
const CLIP_MAGIC: &[u8; 8] = b"CLIPCORE";
/// Current `.clip` format version (see docs/ARCHITECTURE.md).
const CLIP_VERSION: u32 = 2;
/// Temp suffix of a file that is still being written.
const PART_SUFFIX: &str = ".part";

/// Cuts `packets` at the last keyframe at or before `start_idx` (the first
/// packet of the requested range) so the clip decodes from its first frame
/// and still covers the whole range (ADR-008). Returns the cut packets and
/// how many lead-in packets precede `start_idx`.
///
/// With no keyframe at or before `start_idx` the first later keyframe is used
/// and the lead-in is 0 (the clip starts a little late). Empty without any keyframe.
pub fn cut_at_keyframe(
    mut packets: Vec<CompressedPacket>,
    start_idx: usize,
) -> (Vec<CompressedPacket>, usize) {
    let upto = start_idx.min(packets.len().saturating_sub(1));
    let key = packets
        .get(..=upto)
        .and_then(|head| head.iter().rposition(|p| p.is_keyframe))
        .or_else(|| packets.iter().position(|p| p.is_keyframe));
    match key {
        Some(k) => {
            let lead = start_idx.saturating_sub(k).min(packets.len() - 1 - k);
            (packets.split_off(k), lead)
        }
        None => (Vec::new(), 0),
    }
}

/// Lead-in an edit list hides: the pts distance from the first packet to
/// packet `lead`, reduced by however much shorter than `want_ns` the clip would
/// be (the tail dropped to match the audio), so it is `want_ns` long when the
/// extra lead-in exists.
fn clip_preroll_ns(packets: &[CompressedPacket], lead: usize, want_ns: i64) -> i64 {
    let last = &packets[packets.len() - 1];
    let end = last
        .pts
        .saturating_add(i64::try_from(last.duration.as_nanos()).unwrap_or(i64::MAX));
    let shortfall = want_ns.saturating_sub(end.saturating_sub(packets[lead].pts));
    packets[lead]
        .pts
        .saturating_sub(packets[0].pts)
        .saturating_sub(shortfall.clamp(0, MAX_TAIL_COMPENSATION_NS))
        .max(0)
}

/// Writes a `.clip` v2 file:
///
/// ```text
/// "CLIPCORE" | u32 version=2 | u32 packet_count
/// u32 codec_config_len | codec_config bytes
/// per packet: i64 pts_ns | u64 duration_ns | u8 is_keyframe | u32 len | data
/// ```
/// All integers are little-endian.
fn write_clip_file(
    path: &Path,
    packets: &[CompressedPacket],
    codec_config: &[u8],
) -> Result<(), OtomachiError> {
    let part = part_path(path);
    let result = (|| -> Result<(), OtomachiError> {
        let file = std::fs::File::create(&part).map_err(|e| {
            OtomachiError::Storage(format!("failed to create {}: {e}", part.display()))
        })?;
        let mut file = std::io::BufWriter::new(file);

        file.write_all(CLIP_MAGIC).map_err(storage_err)?;
        file.write_all(&CLIP_VERSION.to_le_bytes())
            .map_err(storage_err)?;
        file.write_all(&(packets.len() as u32).to_le_bytes())
            .map_err(storage_err)?;
        file.write_all(&(codec_config.len() as u32).to_le_bytes())
            .map_err(storage_err)?;
        file.write_all(codec_config).map_err(storage_err)?;

        for packet in packets {
            file.write_all(&packet.pts.to_le_bytes())
                .map_err(storage_err)?;
            file.write_all(&(packet.duration.as_nanos() as u64).to_le_bytes())
                .map_err(storage_err)?;
            file.write_all(&[u8::from(packet.is_keyframe)])
                .map_err(storage_err)?;
            file.write_all(&(packet.data.len() as u32).to_le_bytes())
                .map_err(storage_err)?;
            file.write_all(&packet.data).map_err(storage_err)?;
        }

        let file = file.into_inner().map_err(|e| storage_err(e.into_error()))?;
        file.sync_all().map_err(storage_err)?;
        drop(file); // close the handle before renaming (Windows)
        std::fs::rename(&part, path).map_err(storage_err)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

/// `<path>.part`: the temp name a file has until it is complete.
fn part_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(PART_SUFFIX);
    PathBuf::from(name)
}

/// Removes a file, ignoring "not found".
fn remove_quiet(path: &Path) {
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        warn!(path = %path.display(), "cannot remove file: {e}");
    }
}

/// Deletes leftover `*.part` files directly inside `dir` (crash leftovers).
fn remove_stale_parts(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let is_part = path.is_file()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(PART_SUFFIX));
        if is_part && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    info!(removed, dir = %dir.display(), "removed stale .part files");
}

/// Writes the playable MP4 export of the clip. A partial file is removed on
/// failure so no broken `.mp4` is left in the library folder.
/// Writes the `.mp4`. With `audio`, adds the AAC track; its frames are merged
/// with the video by pts (video first on ties), as the muxer expects.
#[allow(clippy::too_many_arguments)] // one call site per input; a struct would only move them
fn write_mp4_file(
    path: &Path,
    width: u32,
    height: u32,
    codec: Codec,
    codec_config: &[u8],
    packets: &[CompressedPacket],
    preroll_ns: i64,
    audio: Option<(&AudioTrackConfig, &[CompressedPacket])>,
) -> Result<(), OtomachiError> {
    let part = part_path(path);
    let result = (|| -> Result<(), OtomachiError> {
        let file = std::fs::File::create(&part).map_err(|e| {
            OtomachiError::Storage(format!("failed to create {}: {e}", part.display()))
        })?;
        let mut writer = Mp4Writer::new_with_codec(
            std::io::BufWriter::new(file),
            width,
            height,
            codec,
            codec_config,
        )?;
        writer.set_preroll(Duration::from_nanos(preroll_ns.max(0) as u64));
        let audio_frames: &[CompressedPacket] = match audio {
            Some((config, frames)) => {
                writer.add_audio_track(config.clone())?;
                frames
            }
            None => &[],
        };
        let mut next_audio = 0;
        for packet in packets {
            while let Some(frame) = audio_frames
                .get(next_audio)
                .filter(|frame| frame.pts < packet.pts)
            {
                writer.write_audio_sample(&frame.data, frame.pts, frame.duration)?;
                next_audio += 1;
            }
            writer.write_sample(
                &packet.data,
                packet.pts,
                packet.duration,
                packet.is_keyframe,
            )?;
        }
        for frame in &audio_frames[next_audio..] {
            writer.write_audio_sample(&frame.data, frame.pts, frame.duration)?;
        }
        let file = writer
            .finish()?
            .into_inner()
            .map_err(|e| storage_err(e.into_error()))?;
        file.sync_all().map_err(storage_err)?;
        drop(file); // close the handle before renaming (Windows)
        std::fs::rename(&part, path).map_err(storage_err)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

fn storage_err(error: std::io::Error) -> OtomachiError {
    // ERROR_DISK_FULL / ERROR_HANDLE_DISK_FULL from WriteFile or the rename.
    if matches!(error.raw_os_error(), Some(112 | 39)) {
        return OtomachiError::Storage(format!("disk full while writing the clip: {error}"));
    }
    OtomachiError::Storage(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn service_lifecycle_and_save() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = EngineConfig::default();
        config.replay_duration_seconds = 5;
        config.target_fps = 30;

        let mut service = EngineService::new(config, dir.path()).unwrap();
        assert_eq!(service.state(), EngineState::Stopped);
        assert!(!service.status().is_recording);

        service.start_replay().unwrap();
        assert_eq!(service.state(), EngineState::Capturing);
        assert!(service.status().is_recording);

        for _ in 0..10 {
            service.record_tick();
        }
        assert!(service.status().buffer_usage_percent > 0.0);

        let saved = service.save_replay("test clip", 5).await.unwrap();
        assert!(saved.path.exists());
        assert_eq!(saved.packet_count, 10);

        let clips = service.storage().list_clips().await.unwrap();
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].id, saved.id);
        assert_eq!(clips[0].resolution, "1920x1080");

        service.stop_capture().unwrap();
        assert_eq!(service.state(), EngineState::Ready);
        assert!(!service.status().is_recording);
    }

    fn test_thumb() -> crate::thumbnail::Thumbnail {
        crate::thumbnail::downscale_bgra(&vec![80u8; 64 * 36 * 4], 64, 36).unwrap()
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn save_writes_a_thumbnail_next_to_the_clip() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(EngineConfig::default(), dir.path()).unwrap();
        service.start_replay().unwrap();
        for _ in 0..10 {
            service.record_tick();
        }
        service.handle_pipeline_event(PipelineEvent::Thumbnail(test_thumb()));
        let saved = service.save_replay("t", 5).await.unwrap();
        assert!(crate::thumbnail::thumbnail_path(&saved.path).is_file());
    }

    #[tokio::test]
    async fn thumbnail_failure_does_not_fail_the_save() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(EngineConfig::default(), dir.path()).unwrap();
        service.start_replay().unwrap();
        for _ in 0..10 {
            service.record_tick();
        }
        // A pixel buffer that does not match the size makes the JPEG encoder fail.
        let bad = crate::thumbnail::Thumbnail {
            bgr: Vec::new(),
            width: 64,
            height: 36,
        };
        service.handle_pipeline_event(PipelineEvent::Thumbnail(bad));
        let saved = service.save_replay("t", 5).await.unwrap();
        assert!(saved.path.is_file());
        assert!(!crate::thumbnail::thumbnail_path(&saved.path).exists());
    }

    #[tokio::test]
    async fn save_empty_buffer_fails() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(EngineConfig::default(), dir.path()).unwrap();
        let err = service.save_replay("empty", 10).await.unwrap_err();
        assert!(matches!(err, OtomachiError::Replay(_)));
    }

    #[tokio::test]
    async fn reconfigure_validates_and_updates() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(EngineConfig::default(), dir.path()).unwrap();

        assert!(service.reconfigure(144, 20_000, None).is_ok());
        assert_eq!(service.status().fps, 144);
        assert_eq!(service.status().bitrate_kbps, 20_000);

        assert!(service.reconfigure(0, 20_000, None).is_err());
        assert!(service.reconfigure(60, 10, None).is_err());
    }

    /// (source_id, fps, bitrate_kbps, codec) of every accepted restart.
    type Calls = std::sync::Arc<std::sync::Mutex<Vec<(String, u32, u32, Codec)>>>;

    struct FakeRunner {
        calls: Calls,
        generation: u64,
        fail_source: Option<String>,
        fail_bitrate: Option<u32>,
        paused: bool,
        /// Last value given to `set_audio`.
        audio: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl CaptureRunner for FakeRunner {
        fn restart(
            &mut self,
            source_id: &str,
            fps: u32,
            bitrate_kbps: u32,
            codec: Codec,
        ) -> Result<(), OtomachiError> {
            if self.fail_source.as_deref() == Some(source_id)
                || self.fail_bitrate == Some(bitrate_kbps)
            {
                return Err(OtomachiError::Capture(format!("refused {source_id}")));
            }
            self.calls
                .lock()
                .unwrap()
                .push((source_id.to_string(), fps, bitrate_kbps, codec));
            self.generation += 1;
            Ok(())
        }
        fn generation(&self) -> u64 {
            self.generation
        }
        fn stop(&mut self) {}
        fn pause(&mut self) {
            self.paused = true;
        }
        fn resume(&mut self) {
            self.paused = false;
        }
        fn is_paused(&self) -> bool {
            self.paused
        }
        fn set_audio(&mut self, enabled: bool) {
            self.audio
                .store(enabled, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn fake_runner(
        calls: &Calls,
        fail_source: Option<&str>,
        fail_bitrate: Option<u32>,
    ) -> Box<FakeRunner> {
        Box::new(FakeRunner {
            calls: calls.clone(),
            generation: 0,
            fail_source: fail_source.map(str::to_string),
            fail_bitrate,
            paused: false,
            audio: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        })
    }

    #[test]
    fn capture_runner_pauses_in_ready_and_resumes_in_capturing() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(EngineConfig::default(), dir.path()).unwrap();
        let calls = Calls::default();
        let runner = fake_runner(&calls, None, None);
        service.attach_capture_runner(runner);
        assert!(
            service.is_capture_paused(),
            "runner should start paused in Stopped state"
        );

        service.start_replay().unwrap();
        assert!(
            !service.is_capture_paused(),
            "runner should unpause in Capturing state"
        );

        service.stop_capture().unwrap();
        assert!(
            service.is_capture_paused(),
            "runner should pause in Ready state"
        );

        service.start_replay().unwrap();
        assert!(
            !service.is_capture_paused(),
            "runner should unpause when resuming capture"
        );
    }

    #[test]
    fn resume_clears_buffer_but_pause_keeps_it() {
        use otomachi_encoder::EncodedPacket;

        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.attach_capture_runner(fake_runner(&calls, None, None));
        service.start_replay().unwrap();
        service.handle_pipeline_event(PipelineEvent::Packet(EncodedPacket {
            pts_ns: 5_000_000_000,
            duration: Duration::from_millis(33),
            data: vec![0, 0, 0, 1, 0x65],
            is_keyframe: true,
        }));
        assert!(service.status().buffer_usage_percent > 0.0);

        service.stop_capture().unwrap();
        assert!(
            service.status().buffer_usage_percent > 0.0,
            "kept while paused"
        );

        service.start_replay().unwrap();
        assert_eq!(
            service.status().buffer_usage_percent,
            0.0,
            "cleared on resume"
        );
    }

    fn small_config() -> EngineConfig {
        let mut config = EngineConfig::default();
        config.replay_duration_seconds = 5;
        config.target_fps = 30;
        config
    }

    #[test]
    fn set_source_simulated_validates_and_clears_buffer() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.start_replay().unwrap();
        for _ in 0..10 {
            service.record_tick();
        }
        assert!(service.status().buffer_usage_percent > 0.0);

        service.set_source("window:desktop").unwrap();
        assert_eq!(service.ipc_config().capture_source_id, "window:desktop");
        assert_eq!(service.status().buffer_usage_percent, 0.0);
        assert_eq!(service.active_source().source_id, "window:desktop");

        assert!(service.set_source("monitor:9").is_err());
        assert!(service.set_source("   ").is_err());
        assert_eq!(service.active_source().source_id, "window:desktop");
    }

    #[test]
    fn set_source_real_restarts_and_keeps_previous_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.attach_capture_runner(fake_runner(&calls, Some("window:99"), None));

        service.set_source("monitor:1").unwrap();
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            &[("monitor:1".to_string(), 30, 16_000, Codec::H264)]
        );
        assert_eq!(service.capture_generation(), 1);
        assert_eq!(service.ipc_config().capture_source_id, "monitor:1");

        assert!(service.set_source("window:99").is_err());
        assert_eq!(service.ipc_config().capture_source_id, "monitor:1");
        assert_eq!(service.capture_generation(), 1);
    }

    fn fake_encoders() -> Vec<EncoderEntry> {
        let entry = |codec: &str, hardware| EncoderEntry {
            codec: codec.to_string(),
            name: format!("fake {codec}"),
            hardware,
            vendor: "Nvenc".to_string(),
            id: if hardware {
                format!("nvenc:{codec}:00000000000000ab")
            } else {
                format!("software:{codec}")
            },
            adapter: if hardware {
                "fake GPU".to_string()
            } else {
                String::new()
            },
        };
        // HEVC: hardware. AV1: software only (must not be accepted). H.264: CPU only.
        vec![
            entry("h264", false),
            entry("hevc", true),
            entry("av1", false),
        ]
    }

    #[test]
    fn encoder_choice_sets_codec_restarts_and_rejects_missing() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.attach_capture_runner(fake_runner(&calls, None, None));
        service.list_encoders = fake_encoders;
        service.set_source("monitor:0").unwrap();
        let patch = |id: &str| SettingsPatch {
            encoder: Some(id.to_string()),
            ..SettingsPatch::default()
        };

        service
            .apply_settings(&patch("nvenc:hevc:00000000000000ab"), false)
            .unwrap();
        assert_eq!(
            service.config().video_codec,
            Codec::Hevc,
            "codec follows the encoder"
        );
        assert_eq!(
            service.ipc_config().video_encoder,
            "nvenc:hevc:00000000000000ab"
        );
        assert_eq!(calls.lock().unwrap().last().unwrap().3, Codec::Hevc);

        let restarts = calls.lock().unwrap().len();
        assert!(
            service
                .apply_settings(&patch("nvenc:av1:00000000000000ab"), false)
                .is_err()
        );
        assert!(service.apply_settings(&patch("garbage"), false).is_err());
        assert_eq!(calls.lock().unwrap().len(), restarts);

        service.apply_settings(&patch("auto"), false).unwrap();
        assert_eq!(service.config().video_encoder, "auto");
    }

    #[test]
    fn codec_change_restarts_pipeline_with_new_codec_and_rejects_bad_ones() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.attach_capture_runner(fake_runner(&calls, None, None));
        service.list_encoders = fake_encoders;
        service.set_source("monitor:0").unwrap();
        service.start_replay().unwrap();
        assert_eq!(service.config().video_codec, Codec::H264);

        service.reconfigure(30, 16_000, Some("hevc")).unwrap();
        assert_eq!(calls.lock().unwrap().last().unwrap().3, Codec::Hevc);
        assert_eq!(service.config().video_codec, Codec::Hevc);
        assert_eq!(service.state(), EngineState::Capturing);
        assert_eq!(
            service.status().buffer_usage_percent,
            0.0,
            "buffers cleared"
        );

        // A later reconfigure without codec keeps HEVC, also across a recovery restart.
        service.reconfigure(60, 8_000, None).unwrap();
        assert_eq!(calls.lock().unwrap().last().unwrap().3, Codec::Hevc);
        service.set_source("monitor:1").unwrap();
        assert_eq!(calls.lock().unwrap().last().unwrap().3, Codec::Hevc);

        // Rejected: unknown name, codec without hardware encoder. Nothing restarts.
        let restarts = calls.lock().unwrap().len();
        assert!(matches!(
            service.reconfigure(60, 8_000, Some("vp9")),
            Err(OtomachiError::Unsupported(m)) if m.contains("vp9")
        ));
        assert!(matches!(
            service.reconfigure(60, 8_000, Some("av1")),
            Err(OtomachiError::Unsupported(m)) if m.contains("no hardware av1")
        ));
        assert_eq!(calls.lock().unwrap().len(), restarts);
        assert_eq!(service.config().video_codec, Codec::Hevc);
        assert_eq!(service.state(), EngineState::Capturing);

        // H.264 is always allowed (CPU fallback rule lives in the pipeline).
        service.reconfigure(60, 8_000, Some("h264")).unwrap();
        assert_eq!(service.config().video_codec, Codec::H264);
    }

    #[test]
    fn changed_codec_config_clears_the_replay_buffer() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        let stream = |config: &[u8]| {
            PipelineEvent::Stream(crate::pipeline::StreamInfo {
                width: 640,
                height: 360,
                codec: Codec::H264,
                codec_config: Some(config.to_vec()),
                backend: "test".into(),
                hardware: true,
                adapter: None,
                gpu_path: true,
                target: None,
            })
        };
        let packet = || {
            PipelineEvent::Packet(otomachi_encoder::EncodedPacket {
                data: vec![0, 0, 0, 1, 0x65],
                pts_ns: 0,
                duration: Duration::from_millis(16),
                is_keyframe: true,
            })
        };
        service.handle_pipeline_event(stream(b"sps-a"));
        service.start_replay().unwrap();
        service.handle_pipeline_event(packet());
        assert!(service.status().buffer_usage_percent > 0.0);
        service.handle_pipeline_event(stream(b"sps-a"));
        assert!(
            service.status().buffer_usage_percent > 0.0,
            "same config keeps it"
        );
        service.handle_pipeline_event(stream(b"sps-b"));
        assert!(
            service.status().buffer_usage_percent == 0.0,
            "new config clears it"
        );
    }

    #[test]
    fn status_reports_active_stream_codec() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        assert_eq!(service.status().codec, None);
        service.handle_pipeline_event(PipelineEvent::Stream(crate::pipeline::StreamInfo {
            width: 640,
            height: 360,
            codec: Codec::Hevc,
            codec_config: None,
            backend: "test".into(),
            hardware: true,
            adapter: Some("Test GPU".into()),
            gpu_path: true,
            target: Some("Pantalla 1".into()),
        }));
        assert_eq!(service.status().codec.as_deref(), Some("hevc"));
    }

    #[test]
    fn reconfigure_restarts_real_pipeline_and_keeps_state_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.attach_capture_runner(fake_runner(&calls, None, Some(1_234)));
        service.set_source("monitor:0").unwrap();
        service.start_replay().unwrap();

        service.reconfigure(60, 8_000, None).unwrap();
        assert_eq!(
            calls.lock().unwrap().last().unwrap(),
            &("monitor:0".to_string(), 60, 8_000, Codec::H264)
        );
        assert_eq!(service.status().fps, 60);
        assert_eq!(service.state(), EngineState::Capturing);

        // Refused restart: settings unchanged, still capturing.
        assert!(service.reconfigure(30, 1_234, None).is_err());
        assert_eq!(service.status().fps, 60);
        assert_eq!(service.status().bitrate_kbps, 8_000);
        assert_eq!(service.state(), EngineState::Capturing);
    }

    fn stream_event() -> PipelineEvent {
        PipelineEvent::Stream(crate::pipeline::StreamInfo {
            width: 640,
            height: 360,
            codec: otomachi_common::Codec::H264,
            codec_config: None,
            backend: "test".into(),
            hardware: true,
            adapter: Some("Test GPU".into()),
            gpu_path: true,
            target: Some("Pantalla 1".into()),
        })
    }

    fn fatal(msg: &str) -> PipelineEvent {
        PipelineEvent::Fatal(msg.into())
    }

    /// Real-pipeline service on a fake runner, source set, optionally recording.
    fn recovery_service(dir: &Path, calls: &Calls, capturing: bool) -> EngineService {
        let mut service = EngineService::new(small_config(), dir).unwrap();
        service.attach_capture_runner(fake_runner(calls, None, None));
        service.set_source("monitor:0").unwrap();
        service.start_replay().unwrap();
        if !capturing {
            service.stop_capture().unwrap();
        }
        service.handle_pipeline_event(stream_event());
        service
    }

    #[test]
    fn fatal_while_capturing_recovers_to_capturing() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = recovery_service(dir.path(), &calls, true);
        service.handle_pipeline_event(PipelineEvent::Packet(otomachi_encoder::EncodedPacket {
            pts_ns: 0,
            duration: Duration::from_millis(33),
            data: vec![0, 0, 0, 1, 0x65],
            is_keyframe: true,
        }));
        assert!(service.status().buffer_usage_percent > 0.0);
        let restarts = calls.lock().unwrap().len();

        let retry = service
            .handle_pipeline_event(fatal("device removed"))
            .unwrap();
        assert_eq!(retry.delay, RECOVERY_BACKOFF[0]);
        assert_eq!(service.state(), EngineState::Recovering);
        assert_eq!(
            service.status().last_error.as_deref(),
            Some("device removed")
        );

        let timeout = service.retry_recovery(retry.token).unwrap();
        assert_eq!(timeout.delay, RECOVERY_STREAM_TIMEOUT);
        assert_eq!(calls.lock().unwrap().len(), restarts + 1);
        assert_eq!(service.state(), EngineState::Recovering);
        assert_eq!(service.status().buffer_usage_percent, 0.0);

        service.handle_pipeline_event(stream_event());
        assert_eq!(service.state(), EngineState::Capturing);
        assert!(!service.is_capture_paused());
        assert_eq!(service.status().last_error, None);
    }

    #[test]
    fn fatal_while_ready_recovers_to_ready_paused() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = recovery_service(dir.path(), &calls, false);
        assert_eq!(service.state(), EngineState::Ready);

        let retry = service.handle_pipeline_event(fatal("boom")).unwrap();
        let timeout = service.retry_recovery(retry.token).unwrap();
        // The new pipeline must run to produce its stream event.
        assert!(!service.is_capture_paused());
        service.handle_pipeline_event(stream_event());
        assert_eq!(service.state(), EngineState::Ready);
        // The stream-timeout check after success is a no-op.
        assert!(service.retry_recovery(timeout.token).is_none());
        assert!(service.is_capture_paused());
        assert_eq!(service.status().last_error, None);
    }

    #[test]
    fn five_failed_attempts_end_in_failed() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = recovery_service(dir.path(), &calls, true);

        let mut retry = service.handle_pipeline_event(fatal("lost 0"));
        for (i, expected) in RECOVERY_BACKOFF.iter().enumerate() {
            let r = retry.expect("retry scheduled");
            assert_eq!(r.delay, *expected);
            service.retry_recovery(r.token);
            // The restarted pipeline fails again.
            retry = service.handle_pipeline_event(fatal(&format!("lost {}", i + 1)));
        }
        assert!(retry.is_none());
        assert_eq!(service.state(), EngineState::Failed);
        assert_eq!(
            service.status().last_error.as_deref(),
            Some("Capture failed and could not recover after 5 attempts: lost 5")
        );
    }

    #[test]
    fn unresolved_dynamic_source_at_startup_is_kept_and_awaited() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.attach_capture_runner(fake_runner(&calls, None, None));
        service.start_replay().unwrap();

        let retry = service
            .wait_for_source("process:game.exe", "not running")
            .expect("retry scheduled");
        assert_eq!(service.state(), EngineState::Recovering);
        assert!(retry.delay <= DYNAMIC_RETRY_DELAY);
        assert_eq!(service.config().capture_source_id, "process:game.exe");

        // The game appears: the retry starts it with the spec and capture resumes.
        service.retry_recovery(retry.token);
        assert_eq!(calls.lock().unwrap().last().unwrap().0, "process:game.exe");
        service.handle_pipeline_event(stream_event());
        assert_eq!(service.state(), EngineState::Capturing);
        assert_eq!(service.config().capture_source_id, "process:game.exe");
    }

    #[test]
    fn recovery_delay_dynamic_never_gives_up() {
        assert_eq!(recovery_delay(5, false), None);
        assert_eq!(recovery_delay(0, false), Some(RECOVERY_BACKOFF[0]));
        assert_eq!(recovery_delay(0, true), Some(RECOVERY_BACKOFF[0]));
        assert_eq!(recovery_delay(4, true), Some(DYNAMIC_RETRY_DELAY));
        assert_eq!(recovery_delay(500, true), Some(DYNAMIC_RETRY_DELAY));
    }

    #[test]
    fn dynamic_source_is_re_resolved_on_every_retry_and_persisted_as_spec() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = recovery_service(dir.path(), &calls, true);
        service.set_source("process:game.exe").unwrap();
        service.handle_pipeline_event(stream_event());
        assert_eq!(service.config().capture_source_id, "process:game.exe");

        let mut retry = service.handle_pipeline_event(fatal("window closed"));
        // Game stays closed far beyond the 5 attempts of a fixed source.
        for i in 0..12 {
            let r = retry.expect("dynamic recovery keeps retrying");
            assert!(r.delay <= DYNAMIC_RETRY_DELAY);
            service.retry_recovery(r.token);
            retry = service.handle_pipeline_event(fatal(&format!("not found {i}")));
        }
        assert_eq!(service.state(), EngineState::Recovering);
        let log = calls.lock().unwrap();
        assert!(log.len() > 12);
        // Each retry hands the runner the spec (so it re-resolves), never a pid.
        assert!(
            log.iter()
                .rev()
                .take(12)
                .all(|(id, ..)| id == "process:game.exe")
        );
    }

    #[test]
    fn stale_or_repeated_fatal_is_ignored_while_recovering() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = recovery_service(dir.path(), &calls, true);
        let retry = service.handle_pipeline_event(fatal("a")).unwrap();
        // Same dead pipeline reports again before the restart: not a new failure.
        assert!(service.handle_pipeline_event(fatal("b")).is_none());
        assert_eq!(service.status().last_error.as_deref(), Some("a"));
        assert!(service.retry_recovery(retry.token).is_some());
        // A stream-less repeat after the restart counts, so the retry token moved on.
        assert!(service.handle_pipeline_event(fatal("c")).is_some());
    }

    #[test]
    fn restart_without_stream_counts_as_failed_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = recovery_service(dir.path(), &calls, true);
        let retry = service.handle_pipeline_event(fatal("boom")).unwrap();
        let timeout = service.retry_recovery(retry.token).unwrap();
        let restarts = calls.lock().unwrap().len();

        // No stream event before the timeout: next attempt is scheduled.
        let next = service.retry_recovery(timeout.token).unwrap();
        assert_eq!(next.delay, RECOVERY_BACKOFF[1]);
        assert_eq!(service.state(), EngineState::Recovering);
        assert!(
            service
                .status()
                .last_error
                .unwrap()
                .contains("no video frames")
        );
        service.retry_recovery(next.token);
        assert_eq!(calls.lock().unwrap().len(), restarts + 1);
    }

    #[tokio::test]
    async fn stale_generation_fatal_is_dropped_by_forwarder() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let service = recovery_service(dir.path(), &calls, true);
        let generation = service.capture_generation();
        let service = std::sync::Arc::new(tokio::sync::Mutex::new(service));
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        tx.send((generation - 1, fatal("old"))).await.unwrap();
        drop(tx);
        crate::pipeline::forward_events(rx, std::sync::Arc::clone(&service)).await;
        assert_eq!(service.lock().await.state(), EngineState::Capturing);
    }

    #[test]
    fn set_source_during_recovery_cancels_pending_retry() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = recovery_service(dir.path(), &calls, true);
        let retry = service.handle_pipeline_event(fatal("boom")).unwrap();

        service.set_source("window:desktop").unwrap();
        let restarts = calls.lock().unwrap().len();
        assert_eq!(service.state(), EngineState::Capturing);
        assert!(service.retry_recovery(retry.token).is_none());
        assert_eq!(calls.lock().unwrap().len(), restarts);
    }

    #[test]
    fn set_source_leaves_failed_when_runner_attached() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = recovery_service(dir.path(), &calls, false);
        service.fail("boom");
        service.set_source("window:desktop").unwrap();
        assert_eq!(service.state(), EngineState::Ready);
        assert!(service.is_capture_paused());
    }

    #[test]
    fn set_source_rejected_after_fatal_failure() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.start_replay().unwrap();
        service.fail("boom");
        assert!(service.set_source("window:desktop").is_err());
    }

    #[test]
    fn warning_is_shown_in_status_without_recovery_or_state_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(EngineConfig::default(), dir.path()).unwrap();
        service.start_replay().unwrap();
        let state = service.state();
        assert_eq!(service.status().warning, None);
        let retry = service.handle_pipeline_event(PipelineEvent::Warning("mic".into()));
        assert!(retry.is_none());
        assert_eq!(service.state(), state);
        assert_eq!(service.status().warning.as_deref(), Some("mic"));
        assert_eq!(service.status().last_error, None);
        service.reset_stream();
        assert_eq!(service.status().warning, None);
    }

    #[test]
    fn active_source_reports_stream_resolution() {
        use otomachi_encoder::EncodedPacket;

        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.set_real_pipeline("monitor:0");
        assert_eq!(
            service.active_source(),
            ActiveSource {
                source_id: "monitor:0".into(),
                width: 0,
                height: 0
            }
        );

        service.handle_pipeline_event(PipelineEvent::Stream(crate::pipeline::StreamInfo {
            width: 1280,
            height: 720,
            codec: otomachi_common::Codec::H264,
            codec_config: None,
            backend: "test".into(),
            hardware: true,
            adapter: Some("Test GPU".into()),
            gpu_path: true,
            target: Some("Pantalla 1".into()),
        }));
        let status = service.status();
        assert_eq!(status.encoder.as_deref(), Some("test"));
        assert_eq!(status.encoder_hardware, Some(true));
        assert_eq!(status.encoder_adapter.as_deref(), Some("Test GPU"));
        assert_eq!(status.gpu_path, Some(true));
        assert_eq!(status.capture_target.as_deref(), Some("Pantalla 1"));
        assert_eq!(
            (
                service.active_source().width,
                service.active_source().height
            ),
            (1280, 720)
        );

        // Packets of the old stream must not survive a source switch.
        service.start_replay().unwrap();
        service.handle_pipeline_event(PipelineEvent::Packet(EncodedPacket {
            pts_ns: 0,
            duration: Duration::from_millis(33),
            data: vec![0, 0, 0, 1, 0x65],
            is_keyframe: true,
        }));
        assert!(service.status().buffer_usage_percent > 0.0);
        service.set_source("window:desktop").unwrap();
        assert_eq!(service.status().buffer_usage_percent, 0.0);
        assert_eq!(service.active_source().width, 0);
    }

    #[test]
    fn sanitize_name_is_safe() {
        assert_eq!(sanitize_name("my clip/../x"), "my_clip____x");
        assert_eq!(sanitize_name("***"), "clip");
        assert_eq!(sanitize_name(""), "clip");
    }

    fn pkt(pts: i64, key: bool, data: Vec<u8>) -> CompressedPacket {
        CompressedPacket::new(Instant::now(), pts, Duration::from_millis(33), data, key)
    }

    fn pkts(n: i64, is_key: impl Fn(i64) -> bool) -> Vec<CompressedPacket> {
        (0..n).map(|i| pkt(i, is_key(i), vec![i as u8])).collect()
    }

    #[test]
    fn cut_starts_at_the_last_keyframe_at_or_before_start() {
        // Keyframes at 1 and 5; the requested range starts at index 7.
        let (t, lead) = cut_at_keyframe(pkts(10, |i| i == 1 || i == 5), 7);
        assert_eq!((t[0].pts, t.len(), lead), (5, 5, 2));
    }

    #[test]
    fn cut_without_an_earlier_keyframe_takes_the_next_one() {
        let (t, lead) = cut_at_keyframe(pkts(6, |i| i == 4), 2);
        assert_eq!((t[0].pts, lead), (4, 0));
        assert!(cut_at_keyframe(pkts(1, |_| false), 0).0.is_empty());
    }

    #[test]
    fn cut_with_start_on_a_keyframe_has_no_lead_in() {
        let (t, lead) = cut_at_keyframe(pkts(6, |i| i % 3 == 0), 3);
        assert_eq!((t[0].pts, t.len(), lead), (3, 3, 0));
    }

    #[test]
    fn clip_file_v2_layout() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.clip");
        let packets = vec![pkt(100, true, vec![9, 8, 7]), pkt(200, false, vec![6])];
        write_clip_file(&path, &packets, &[0, 0, 0, 1, 0x67]).unwrap();
        let b = std::fs::read(&path).unwrap();

        assert_eq!(&b[..8], b"CLIPCORE");
        assert_eq!(u32::from_le_bytes(b[8..12].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(b[12..16].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(b[16..20].try_into().unwrap()), 5);
        assert_eq!(&b[20..25], &[0, 0, 0, 1, 0x67]);
        // first packet record
        assert_eq!(i64::from_le_bytes(b[25..33].try_into().unwrap()), 100);
        assert_eq!(
            u64::from_le_bytes(b[33..41].try_into().unwrap()),
            33_000_000
        );
        assert_eq!(b[41], 1);
        assert_eq!(u32::from_le_bytes(b[42..46].try_into().unwrap()), 3);
        assert_eq!(&b[46..49], &[9, 8, 7]);
        // second record: 8 + 8 + 1 + 4 + 1 bytes
        assert_eq!(b.len(), 49 + 22);
    }

    /// Minimal but parseable SPS (Main, level 3.0) and PPS.
    const TEST_SPS: [u8; 8] = [0x67, 0x4D, 0x40, 0x1E, 0x9A, 0x66, 0x02, 0x80];
    const TEST_PPS: [u8; 4] = [0x68, 0xEE, 0x3C, 0x80];

    #[tokio::test]
    async fn pipeline_events_feed_buffer_and_fail_state() {
        use otomachi_encoder::EncodedPacket;

        let dir = tempfile::tempdir().unwrap();
        let mut config = EngineConfig::default();
        config.replay_duration_seconds = 5;
        config.target_fps = 30;
        let mut service = EngineService::new(config, dir.path()).unwrap();
        service.set_real_pipeline("monitor:0");

        let packet = |pts: i64, key: bool| {
            PipelineEvent::Packet(EncodedPacket {
                pts_ns: pts,
                duration: Duration::from_millis(33),
                data: vec![0, 0, 0, 1, 0x65, 1, 2, 3],
                is_keyframe: key,
            })
        };

        // Not recording: ignored.
        service.handle_pipeline_event(packet(0, true));
        assert_eq!(service.status().buffer_usage_percent, 0.0);

        let mut codec_config = vec![0, 0, 0, 1];
        codec_config.extend_from_slice(&TEST_SPS);
        codec_config.extend_from_slice(&[0, 0, 0, 1]);
        codec_config.extend_from_slice(&TEST_PPS);

        service.start_replay().unwrap();
        service.handle_pipeline_event(PipelineEvent::Stream(crate::pipeline::StreamInfo {
            width: 640,
            height: 360,
            codec: otomachi_common::Codec::H264,
            codec_config: Some(codec_config),
            backend: "test".into(),
            hardware: true,
            adapter: Some("Test GPU".into()),
            gpu_path: true,
            target: Some("Pantalla 1".into()),
        }));
        service.handle_pipeline_event(packet(0, false));
        service.handle_pipeline_event(packet(33_000_000, true));
        service.handle_pipeline_event(packet(66_000_000, false));

        let saved = service.save_replay("real", 5).await.unwrap();
        // The leading non-keyframe is trimmed away.
        assert_eq!(saved.packet_count, 2);
        // Real pipeline: the returned path is the MP4, with the .clip next to it.
        assert_eq!(saved.path.extension().and_then(|e| e.to_str()), Some("mp4"));
        let mp4 = std::fs::read(&saved.path).unwrap();
        assert_eq!(&mp4[4..8], b"ftyp");
        assert!(saved.path.with_extension("clip").exists());
        assert!(!saved.path.with_extension("h264").exists());
        let clips = service.storage().list_clips().await.unwrap();
        assert_eq!(clips[0].resolution, "640x360");
        assert_eq!(clips[0].file_path, saved.path.to_string_lossy());

        service.handle_pipeline_event(PipelineEvent::Fatal("boom".into()));
        assert_eq!(service.state(), EngineState::Failed);
        assert_eq!(service.status().last_error.as_deref(), Some("boom"));
    }

    fn has_bytes(data: &[u8], needle: &[u8]) -> bool {
        data.windows(needle.len()).any(|w| w == needle)
    }

    /// Video packet for the audio tests: 33 ms long, data irrelevant to the window.
    fn video_at(pts: i64) -> CompressedPacket {
        CompressedPacket::new(
            Instant::now(),
            pts,
            Duration::from_millis(33),
            vec![0, 0, 0, 1, 0x41, 1],
            false,
        )
    }

    #[tokio::test]
    async fn audio_window_selects_frames_by_pts_and_needs_an_audio_stream() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = EngineConfig::default();
        config.replay_duration_seconds = 5;
        let mut service = EngineService::new(config, dir.path()).unwrap();
        service.set_real_pipeline("monitor:0");
        service.start_replay().unwrap();

        let frame = |pts: i64| {
            PipelineEvent::Audio(otomachi_encoder::EncodedAudioPacket {
                pts_ns: pts,
                duration: Duration::from_nanos(21_333_333),
                data: vec![0x21, 1, 2],
            })
        };
        // Frames every 21.333 ms from -40 ms, i.e. some before the clip starts.
        let mut pts = -40_000_000i64;
        for _ in 0..30 {
            service.handle_pipeline_event(frame(pts));
            pts += 21_333_333;
        }

        // Without an AudioStream event the clip has no audio at all.
        let video = [video_at(0), video_at(33_000_000)];
        assert!(service.audio_window(&video).is_empty());

        service.handle_pipeline_event(PipelineEvent::AudioStream(
            crate::pipeline::AudioStreamInfo {
                sample_rate: 48_000,
                channels: 2,
                audio_specific_config: vec![0x11, 0x90],
                average_bitrate: 160_000,
            },
        ));
        // The video span is [0, 66 ms): frames k = 2, 3, 4 of -40 ms + k * 21.333333 ms.
        let window = service.audio_window(&video);
        let pts: Vec<i64> = window.iter().map(|p| p.pts).collect();
        assert_eq!(pts, vec![2_666_666, 23_999_999, 45_333_332]);
        assert!(
            window.iter().all(|p| p.is_keyframe),
            "AAC frames are sync samples"
        );
    }

    #[tokio::test]
    async fn av_window_drops_video_tail_past_the_last_audio_frame() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = EngineConfig::default();
        config.replay_duration_seconds = 5;
        let mut service = EngineService::new(config, dir.path()).unwrap();
        service.set_real_pipeline("monitor:0");
        service.start_replay().unwrap();
        service.handle_pipeline_event(PipelineEvent::AudioStream(
            crate::pipeline::AudioStreamInfo {
                sample_rate: 48_000,
                channels: 2,
                audio_specific_config: vec![0x11, 0x90],
                average_bitrate: 160_000,
            },
        ));
        // Audio lags: frames cover [0, 106.7 ms) while video covers [0, 330 ms).
        for k in 0..5i64 {
            service.handle_pipeline_event(PipelineEvent::Audio(
                otomachi_encoder::EncodedAudioPacket {
                    pts_ns: k * 21_333_333,
                    duration: Duration::from_nanos(21_333_333),
                    data: vec![0x21, 1],
                },
            ));
        }
        let video: Vec<_> = (0..10).map(|k| video_at(k * 33_000_000)).collect();
        let (kept, audio) = service.av_window(&video);
        // Frames whose midpoint is before the audio end are kept: 0, 33, 66 (ends 99 ms).
        assert_eq!(kept.len(), 3, "video tail trimmed to the audio end");
        assert_eq!(audio.len(), 5);
        let video_end = kept.last().unwrap().pts + 33_000_000;
        let audio_end = audio.last().unwrap().pts + 21_333_333;
        assert!(
            (video_end - audio_end).abs() <= 21_333_333,
            "A/V ends within one AAC frame"
        );
    }

    #[test]
    fn write_mp4_file_adds_the_audio_track_when_given() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("av.mp4");
        let mut codec_config = vec![0, 0, 0, 1];
        codec_config.extend_from_slice(&TEST_SPS);
        codec_config.extend_from_slice(&[0, 0, 0, 1]);
        codec_config.extend_from_slice(&TEST_PPS);
        let video = vec![
            pkt(0, true, vec![0, 0, 0, 1, 0x65, 1, 2, 3]),
            pkt(33_000_000, false, vec![0, 0, 0, 1, 0x41, 4, 5]),
        ];
        let audio: Vec<CompressedPacket> = (0..3)
            .map(|i| {
                CompressedPacket::new(
                    Instant::now(),
                    i * 21_333_333,
                    Duration::from_nanos(21_333_333),
                    vec![0x21, i as u8],
                    true,
                )
            })
            .collect();
        let config = AudioTrackConfig {
            sample_rate: 48_000,
            channels: 2,
            audio_specific_config: vec![0x11, 0x90],
            average_bitrate: 160_000,
        };
        write_mp4_file(
            &path,
            640,
            360,
            Codec::H264,
            &codec_config,
            &video,
            0,
            Some((&config, &audio)),
        )
        .unwrap();
        let mp4 = std::fs::read(&path).unwrap();
        assert!(has_bytes(&mp4, b"soun"), "audio handler missing");
        assert!(has_bytes(&mp4, b"mp4a"), "mp4a sample entry missing");

        // Without audio the same call writes a video-only file.
        let video_only = dir.path().join("v.mp4");
        write_mp4_file(
            &video_only,
            640,
            360,
            Codec::H264,
            &codec_config,
            &video,
            0,
            None,
        )
        .unwrap();
        let mp4 = std::fs::read(&video_only).unwrap();
        assert!(!has_bytes(&mp4, b"soun"));
    }

    #[tokio::test]
    async fn simulated_save_keeps_clip_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = EngineConfig::default();
        config.replay_duration_seconds = 5;
        config.target_fps = 30;
        let mut service = EngineService::new(config, dir.path()).unwrap();
        service.start_replay().unwrap();
        for _ in 0..3 {
            service.record_tick();
        }
        let saved = service.save_replay("sim", 5).await.unwrap();
        assert_eq!(
            saved.path.extension().and_then(|e| e.to_str()),
            Some("clip")
        );
        assert!(!saved.path.with_extension("mp4").exists());
    }

    #[test]
    fn write_mp4_file_removes_partial_output_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.mp4");
        // Codec config without SPS/PPS: the muxer refuses and no file is left.
        let packets = vec![pkt(0, true, vec![0, 0, 0, 1, 0x65, 1])];
        assert!(
            write_mp4_file(
                &path,
                640,
                360,
                Codec::H264,
                &[0, 0, 0, 1, 0x65],
                &packets,
                0,
                None
            )
            .is_err()
        );
        assert!(!path.exists());
        assert!(!part_path(&path).exists());
    }

    fn part_files(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.to_string_lossy().ends_with(PART_SUFFIX))
            .collect()
    }

    #[tokio::test]
    async fn save_leaves_no_part_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.start_replay().unwrap();
        for _ in 0..10 {
            service.record_tick();
        }
        let saved = service.save_replay("atomic", 5).await.unwrap();
        assert!(saved.path.exists());
        assert!(part_files(dir.path()).is_empty());
    }

    #[test]
    fn new_removes_stale_part_files_only() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("foo.mp4.part"), b"x").unwrap();
        std::fs::write(dir.path().join("keep.mp4"), b"x").unwrap();
        EngineService::new(small_config(), dir.path()).unwrap();
        assert!(!dir.path().join("foo.mp4.part").exists());
        assert!(dir.path().join("keep.mp4").exists());
    }

    #[test]
    fn write_clip_file_failure_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        // Parent directory does not exist: creating the `.part` fails.
        let path = dir.path().join("missing").join("x.clip");
        assert!(write_clip_file(&path, &[pkt(0, true, vec![1])], &[]).is_err());
        assert!(!path.exists() && !part_path(&path).exists());
    }

    #[test]
    fn required_clip_bytes_counts_every_copy_plus_the_margin() {
        assert_eq!(required_clip_bytes(0, 2), CLIP_SPACE_MARGIN);
        assert_eq!(required_clip_bytes(1_000, 2), 2_000 + CLIP_SPACE_MARGIN);
        assert_eq!(required_clip_bytes(1_000, 1), 1_000 + CLIP_SPACE_MARGIN);
        // Saturates instead of overflowing on absurd sizes.
        assert_eq!(required_clip_bytes(u64::MAX, 2), u64::MAX);
    }

    #[test]
    fn ensure_clip_space_rejects_an_impossible_clip() {
        let dir = tempfile::tempdir().unwrap();
        let err = ensure_clip_space(dir.path(), u64::MAX).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("No hay espacio en disco"), "{message}");
        // A clip of a few bytes always fits in the temporary folder.
        assert!(ensure_clip_space(dir.path(), 1).is_ok());
        // An unknown volume never blocks the save.
        assert!(ensure_clip_space(&dir.path().join("missing"), u64::MAX).is_ok());
    }

    #[test]
    fn check_free_space_reports_the_missing_megabytes() {
        let mib = 1024 * 1024;
        let dir = Path::new("D:/clips");
        let err = check_free_space(dir, 500 * mib, Some(300 * mib)).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("faltan 200 MB"), "{message}");
        assert!(message.contains("clips"), "{message}");
        assert!(check_free_space(dir, 500 * mib, Some(500 * mib)).is_ok());
    }

    #[test]
    fn failed_rename_leaves_no_clip_and_no_part() {
        let dir = tempfile::tempdir().unwrap();
        // The final name is an existing folder: the rename cannot succeed.
        let path = dir.path().join("x.clip");
        std::fs::create_dir(&path).unwrap();
        assert!(write_clip_file(&path, &[pkt(0, true, vec![1])], &[]).is_err());
        assert!(part_files(dir.path()).is_empty());
        assert!(path.is_dir());
    }

    #[test]
    fn storage_err_calls_a_full_disk_a_full_disk() {
        let full = std::io::Error::from_raw_os_error(112);
        assert!(storage_err(full).to_string().contains("disk full"));
        let handle_full = std::io::Error::from_raw_os_error(39);
        assert!(storage_err(handle_full).to_string().contains("disk full"));
        let other = std::io::Error::from_raw_os_error(5);
        assert!(!storage_err(other).to_string().contains("disk full"));
    }

    #[tokio::test]
    async fn failed_mp4_removes_the_clip_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.set_real_pipeline("monitor:0");
        service.start_replay().unwrap();
        service.handle_pipeline_event(PipelineEvent::Packet(otomachi_encoder::EncodedPacket {
            pts_ns: 0,
            duration: Duration::from_millis(33),
            data: vec![0, 0, 0, 1, 0x65, 1],
            is_keyframe: true,
        }));
        // No stream resolution: the MP4 step fails after the `.clip` was written.
        assert!(service.save_replay("orphan", 5).await.is_err());
        let files: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().collect();
        assert!(
            files
                .iter()
                .all(|e| e.path().extension().is_none_or(|x| x != "clip"))
        );
        assert!(part_files(dir.path()).is_empty());
    }

    #[test]
    fn persist_config_saves_live_settings_only_when_path_is_set() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();

        // No path configured: nothing is written.
        service.reconfigure(50, 9_000, None).unwrap();
        service.persist_config();
        assert!(!config_path.exists());

        service.set_config_path(Some(config_path.clone()));
        service.set_source("window:desktop").unwrap();
        service.reconfigure(60, 12_000, None).unwrap();
        service.persist_config();

        let (saved, _) = EngineConfig::load_or_default(&config_path).unwrap();
        assert_eq!(saved.target_fps, 60);
        assert_eq!(saved.target_bitrate_kbps, 12_000);
        assert_eq!(saved.capture_source_id, "window:desktop");
    }

    #[test]
    fn rejected_source_keeps_persisted_source() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.set_source("window:desktop").unwrap();
        assert!(service.set_source("monitor:9").is_err());
        assert_eq!(service.config().capture_source_id, "window:desktop");
    }

    // ---- ADR-022: settings surface ----

    fn patch() -> SettingsPatch {
        SettingsPatch::default()
    }

    /// Hotkey owner that records registrations; `taken` combos are refused.
    struct FakeHotkey {
        active: Option<String>,
        taken: Vec<String>,
    }

    impl HotkeyBinding for FakeHotkey {
        fn rebind(&mut self, combo: &str) -> Result<(), HotkeyError> {
            if self.taken.iter().any(|t| t == combo) {
                return Err(HotkeyError::Register {
                    combo: combo.to_string(),
                    reason: "taken".to_string(),
                });
            }
            self.active = Some(combo.to_string());
            Ok(())
        }
        fn active(&self) -> Option<&str> {
            self.active.as_deref()
        }
    }

    fn fake_hotkey(active: &str, taken: &[&str]) -> Box<FakeHotkey> {
        Box::new(FakeHotkey {
            active: Some(active.to_string()),
            taken: taken.iter().map(|t| t.to_string()).collect(),
        })
    }

    #[test]
    fn update_settings_rejects_each_invalid_field_and_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f.txt");
        std::fs::write(&file, b"x").unwrap();
        let calls = Calls::default();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.attach_capture_runner(fake_runner(&calls, None, None));
        service.list_encoders = fake_encoders; // AV1 without hardware
        let before = service.ipc_config();

        let text = |p: &Path| Some(p.to_string_lossy().into_owned());
        let cases = [
            (
                "replay_duration_seconds",
                SettingsPatch {
                    replay_duration_seconds: Some(4),
                    ..patch()
                },
            ),
            (
                "replay_duration_seconds",
                SettingsPatch {
                    replay_duration_seconds: Some(61),
                    ..patch()
                },
            ),
            (
                "hotkey",
                SettingsPatch {
                    hotkey: Some("F9".into()),
                    ..patch()
                },
            ),
            (
                "hotkey",
                SettingsPatch {
                    hotkey: Some("Ctrl+Foo".into()),
                    ..patch()
                },
            ),
            (
                "output_dir",
                SettingsPatch {
                    output_dir: Some(r"relative\dir".into()),
                    ..patch()
                },
            ),
            (
                "output_dir",
                SettingsPatch {
                    output_dir: text(&file),
                    ..patch()
                },
            ),
            (
                "output_dir",
                SettingsPatch {
                    output_dir: text(&dir.path().join("..").join("x")),
                    ..patch()
                },
            ),
            (
                "output_dir",
                SettingsPatch {
                    output_dir: text(&file.join("child")),
                    ..patch()
                },
            ),
            (
                "output_resolution",
                SettingsPatch {
                    output_resolution: Some("4k".into()),
                    ..patch()
                },
            ),
            (
                "quality_preset",
                SettingsPatch {
                    quality_preset: Some("turbo".into()),
                    ..patch()
                },
            ),
            (
                "fps",
                SettingsPatch {
                    fps: Some(45),
                    ..patch()
                },
            ),
            (
                "fps",
                SettingsPatch {
                    fps: Some(0),
                    ..patch()
                },
            ),
            (
                "bitrate_kbps",
                SettingsPatch {
                    bitrate_kbps: Some(999),
                    ..patch()
                },
            ),
            (
                "bitrate_kbps",
                SettingsPatch {
                    bitrate_kbps: Some(MAX_BITRATE_KBPS + 1),
                    ..patch()
                },
            ),
            (
                "codec",
                SettingsPatch {
                    codec: Some("vp9".into()),
                    ..patch()
                },
            ),
            (
                "codec",
                SettingsPatch {
                    codec: Some("av1".into()),
                    ..patch()
                },
            ),
            (
                "mic_device_id",
                SettingsPatch {
                    mic_device_id: Some("bad\u{7}id".into()),
                    ..patch()
                },
            ),
        ];
        for (field, bad) in cases {
            let err = service.update_settings(&bad).unwrap_err().to_string();
            assert!(err.contains(field), "{field} not named in: {err}");
        }
        assert_eq!(service.ipc_config(), before);
        assert!(calls.lock().unwrap().is_empty(), "nothing restarted");
    }

    #[test]
    fn bitrate_above_100_mbps_is_rejected_with_the_range_message() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.attach_capture_runner(fake_runner(&calls, None, None));

        let err = service
            .update_settings(&SettingsPatch {
                bitrate_kbps: Some(MAX_BITRATE_KBPS + 1),
                ..patch()
            })
            .unwrap_err();

        assert!(
            err.to_string()
                .contains("bitrate_kbps: must be between 1000 and 100000 kbps, got 100001")
        );
        assert!(calls.lock().unwrap().is_empty(), "nothing restarted");
    }

    #[test]
    fn update_settings_is_atomic_one_bad_field_rejects_the_whole_patch() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.attach_capture_runner(fake_runner(&calls, None, None));
        let before = service.ipc_config();
        let err = service
            .update_settings(&SettingsPatch {
                fps: Some(60),
                replay_duration_seconds: Some(30),
                hotkey: Some("Ctrl+Foo".into()),
                ..patch()
            })
            .unwrap_err();
        assert!(err.to_string().contains("hotkey"));
        assert_eq!(service.ipc_config(), before);
        assert!(calls.lock().unwrap().is_empty());
    }

    #[test]
    fn quality_preset_sets_fps_and_bitrate_and_manual_values_make_it_custom() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        let preset = |name: &str| SettingsPatch {
            quality_preset: Some(name.into()),
            ..patch()
        };
        let state = |s: &EngineService| {
            (
                s.config().target_fps,
                s.config().target_bitrate_kbps,
                s.config().quality_preset.clone(),
            )
        };

        service.update_settings(&preset("alta")).unwrap();
        assert_eq!(state(&service), (60, 30_000, "alta".to_string()));
        service.update_settings(&preset("Rendimiento")).unwrap();
        assert_eq!(state(&service), (30, 8_000, "rendimiento".to_string()));

        // Manual fps no longer matches the preset.
        service
            .update_settings(&SettingsPatch {
                fps: Some(60),
                ..patch()
            })
            .unwrap();
        assert_eq!(state(&service), (60, 8_000, "personalizado".to_string()));
        // "personalizado" alone keeps the manual values.
        service.update_settings(&preset("personalizado")).unwrap();
        assert_eq!(state(&service), (60, 8_000, "personalizado".to_string()));
        // Explicit values in the same patch win over the preset.
        service
            .update_settings(&SettingsPatch {
                quality_preset: Some("equilibrado".into()),
                fps: Some(30),
                ..patch()
            })
            .unwrap();
        assert_eq!(state(&service), (30, 16_000, "personalizado".to_string()));
        // Matching values keep the preset.
        service
            .update_settings(&SettingsPatch {
                quality_preset: Some("alta".into()),
                fps: Some(60),
                bitrate_kbps: Some(30_000),
                ..patch()
            })
            .unwrap();
        assert_eq!(state(&service).2, "alta");
    }

    #[test]
    fn replay_duration_change_resizes_and_clears_the_buffer() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap(); // (5 + 1) s * 30 fps
        service.start_replay().unwrap();
        for _ in 0..200 {
            service.record_tick();
        }
        assert_eq!(service.status().buffer_usage_percent, 100.0);

        service
            .update_settings(&SettingsPatch {
                replay_duration_seconds: Some(10),
                ..patch()
            })
            .unwrap();
        assert_eq!(service.status().replay_duration_seconds, 10);
        assert_eq!(service.status().buffer_usage_percent, 0.0);
        assert_eq!(service.state(), EngineState::Capturing, "no restart needed");
        for _ in 0..200 {
            service.record_tick();
        }
        assert_eq!(service.status().buffer_usage_percent, 60.6); // 200 of 330 ((10 + 1) s x 30 fps)
    }

    #[test]
    fn capture_affecting_changes_restart_the_pipeline_once() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let runner = fake_runner(&calls, None, None);
        let audio = runner.audio.clone();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.attach_capture_runner(runner);
        service.set_source("monitor:0").unwrap();
        let restarts = || calls.lock().unwrap().len();
        assert_eq!(restarts(), 1);

        service
            .update_settings(&SettingsPatch {
                fps: Some(60),
                bitrate_kbps: Some(9_000),
                system_audio_enabled: Some(false),
                mic_enabled: Some(true),
                output_resolution: Some("720p".into()),
                ..patch()
            })
            .unwrap();
        assert_eq!(restarts(), 2, "one restart for the whole patch");
        assert_eq!(
            calls.lock().unwrap().last().unwrap(),
            &("monitor:0".to_string(), 60, 9_000, Codec::H264)
        );
        assert!(!audio.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!service.config().system_audio_enabled && service.config().mic_enabled);

        // Not capture-affecting, or unchanged: no restart.
        service
            .update_settings(&SettingsPatch {
                replay_duration_seconds: Some(20),
                hotkey: Some("Alt+F10".into()),
                system_audio_enabled: Some(false),
                fps: Some(60),
                ..patch()
            })
            .unwrap();
        assert_eq!(restarts(), 2);
    }

    #[test]
    fn failed_restart_changes_nothing_and_restores_audio_and_hotkey() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let runner = fake_runner(&calls, None, Some(5_000));
        let audio = runner.audio.clone();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.attach_capture_runner(runner);
        service.set_hotkey_binding(fake_hotkey("Ctrl+Shift+F9", &[]));
        let before = service.ipc_config();

        let err = service.update_settings(&SettingsPatch {
            bitrate_kbps: Some(5_000),
            system_audio_enabled: Some(false),
            hotkey: Some("Alt+F10".into()),
            replay_duration_seconds: Some(30),
            ..patch()
        });
        assert!(err.is_err());
        assert_eq!(service.ipc_config(), before);
        assert!(audio.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(service.status().hotkey, "Ctrl+Shift+F9");
        assert_eq!(service.status().replay_duration_seconds, 5);
    }

    #[test]
    fn hotkey_change_registers_the_new_combo_and_a_taken_one_keeps_the_old() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        // No owner (simulated): the configured combo is shown, not registered.
        assert_eq!(service.status().hotkey, "Ctrl+Shift+F9");
        assert!(!service.status().hotkey_registered);

        service.set_hotkey_binding(fake_hotkey("Ctrl+Shift+F9", &["Ctrl+Alt+F1"]));
        assert!(service.status().hotkey_registered);

        let set = |combo: &str| SettingsPatch {
            hotkey: Some(combo.into()),
            ..patch()
        };
        service.update_settings(&set("Alt+F10")).unwrap();
        assert_eq!(service.status().hotkey, "Alt+F10");
        assert_eq!(service.ipc_config().hotkey, "Alt+F10");
        assert_eq!(service.config().hotkey_save, "Alt+F10");

        let err = service.update_settings(&set("Ctrl+Alt+F1")).unwrap_err();
        assert!(matches!(
            err,
            OtomachiError::Config(ConfigError::HotkeyInUse)
        ));
        assert_eq!(
            ConfigError::HotkeyInUse.to_string(),
            "Atajo en uso por otra aplicación"
        );
        assert_eq!(service.status().hotkey, "Alt+F10", "old combo stays");
        assert!(service.status().hotkey_registered);
        assert_eq!(service.config().hotkey_save, "Alt+F10");
    }

    #[test]
    fn replay_enabled_starts_and_stops_capture_and_is_kept_in_config() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        assert!(service.config().replay_enabled);
        service.start_replay().unwrap();

        let set = |on| SettingsPatch {
            replay_enabled: Some(on),
            ..patch()
        };
        service.update_settings(&set(false)).unwrap();
        assert_eq!(service.state(), EngineState::Ready);
        assert!(!service.config().replay_enabled && !service.ipc_config().replay_enabled);
        service.update_settings(&set(true)).unwrap();
        assert_eq!(service.state(), EngineState::Capturing);
        assert!(service.config().replay_enabled);

        service.set_replay_enabled(false);
        assert!(!service.ipc_config().replay_enabled);

        service.fail("boom");
        let err = service.update_settings(&set(true)).unwrap_err();
        assert!(err.to_string().contains("replay_enabled"), "{err}");
    }

    #[tokio::test]
    async fn output_dir_change_writes_clips_there_and_they_can_still_be_deleted() {
        let lib = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let clips = other.path().join("my clips").join("sub"); // does not exist yet
        let mut service = EngineService::new(small_config(), lib.path()).unwrap();
        service.start_replay().unwrap();
        for _ in 0..10 {
            service.record_tick();
        }

        service
            .update_settings(&SettingsPatch {
                output_dir: Some(clips.to_string_lossy().into_owned()),
                ..patch()
            })
            .unwrap();
        assert!(clips.is_dir());
        assert_eq!(service.ipc_config().output_path, clips.to_string_lossy());
        assert_eq!(
            service.config().output_dir.as_deref(),
            Some(clips.as_path())
        );

        let saved = service.save_replay("moved", 5).await.unwrap();
        assert!(saved.path.starts_with(&clips) && saved.path.exists());
        assert!(lib.path().join("clips.db").exists(), "library DB stays put");
        assert!(!lib.path().join(saved.path.file_name().unwrap()).exists());

        // M9: the configured folder is allowed, so the clip is really deleted.
        let report = service
            .storage()
            .delete_clip_and_files(&saved.id)
            .await
            .unwrap();
        assert_eq!(report.removed.len(), 1);
        assert!(report.skipped_outside.is_empty());
        assert!(!saved.path.exists());

        // "" goes back to the library folder.
        service
            .update_settings(&SettingsPatch {
                output_dir: Some(String::new()),
                ..patch()
            })
            .unwrap();
        assert_eq!(
            service.ipc_config().output_path,
            lib.path().to_string_lossy()
        );
        assert_eq!(service.config().output_dir, None);
    }

    #[test]
    fn output_dir_text_rules() {
        assert_eq!(parse_output_dir("  ").unwrap(), None);
        assert!(parse_output_dir(r"C:\").unwrap_err().contains("drive root"));
        assert!(parse_output_dir("rel").unwrap_err().contains("absolute"));
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            parse_output_dir(dir.path().to_str().unwrap()).unwrap(),
            Some(dir.path().to_path_buf())
        );
    }

    #[tokio::test]
    async fn saves_update_clip_counter_last_clip_and_last_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();

        // Empty buffer: the failure is visible in the status.
        assert!(service.save_quick("hotkey").await.is_err());
        let status = service.status();
        assert_eq!((status.clips_saved, status.last_clip), (0, None));
        assert!(status.last_save_error.unwrap().contains("empty"));

        service.start_replay().unwrap();
        for _ in 0..10 {
            service.record_tick();
        }
        let saved = service.save_quick("hotkey").await.unwrap();
        let status = service.status();
        assert_eq!(status.clips_saved, 1);
        assert_eq!(status.last_save_error, None);
        let last = status.last_clip.unwrap();
        assert_eq!(
            (last.id.as_str(), last.source.as_str()),
            (saved.id.as_str(), "hotkey")
        );
        assert_eq!(last.path, saved.path.to_string_lossy());
        assert!(last.duration_seconds > 0.3 && last.duration_seconds < 0.4);

        // Unknown labels count as "ui".
        service.save_replay_from("a", 5, "weird").await.unwrap();
        assert_eq!(service.status().clips_saved, 2);
        assert_eq!(service.status().last_clip.unwrap().source, "ui");
    }

    fn fake_devices() -> Vec<AudioDeviceEntry> {
        let entry = |id: &str, kind: &str, is_default| AudioDeviceEntry {
            id: id.to_string(),
            name: format!("dev {id}"),
            is_default,
            kind: kind.to_string(),
        };
        vec![
            entry("r1", "render", true),
            entry("m1", "capture", true),
            entry("m2", "capture", false),
        ]
    }

    #[test]
    fn audio_devices_empty_when_simulated_and_mic_id_must_be_a_microphone() {
        let dir = tempfile::tempdir().unwrap();
        let mut simulated = EngineService::new(small_config(), dir.path()).unwrap();
        simulated.list_audio_devices = fake_devices;
        assert!(simulated.audio_devices().is_empty());

        let calls = Calls::default();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.attach_capture_runner(fake_runner(&calls, None, None));
        service.list_audio_devices = fake_devices;
        assert_eq!(service.audio_devices().len(), 3);

        let mic = |id: &str| SettingsPatch {
            mic_device_id: Some(id.into()),
            ..patch()
        };
        service.update_settings(&mic("m2")).unwrap();
        assert_eq!(service.config().mic_device_id.as_deref(), Some("m2"));
        assert_eq!(service.ipc_config().mic_device_id.as_deref(), Some("m2"));
        for bad in ["nope", "r1"] {
            let err = service.update_settings(&mic(bad)).unwrap_err();
            assert!(err.to_string().contains("mic_device_id"), "{bad}: {err}");
        }
        assert_eq!(service.config().mic_device_id.as_deref(), Some("m2"));
        service.update_settings(&mic("")).unwrap();
        assert_eq!(service.config().mic_device_id, None);
    }

    #[cfg(windows)]
    #[test]
    fn real_audio_devices_have_known_kinds() {
        for d in real_audio_devices() {
            assert!(d.kind == "render" || d.kind == "capture");
            assert!(!d.id.is_empty());
        }
    }

    #[test]
    fn settings_survive_persist_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.set_config_path(Some(config_path.clone()));
        service
            .update_settings(&SettingsPatch {
                replay_duration_seconds: Some(45),
                hotkey: Some("Alt+F10".into()),
                replay_enabled: Some(false),
                system_audio_enabled: Some(false),
                mic_enabled: Some(true),
                mic_device_id: Some("m1".into()),
                output_resolution: Some("1080p".into()),
                quality_preset: Some("alta".into()),
                ..patch()
            })
            .unwrap();
        service.persist_config();

        let (saved, _) = EngineConfig::load_or_default(&config_path).unwrap();
        assert_eq!(saved.replay_duration_seconds, 45);
        assert_eq!(saved.hotkey_save, "Alt+F10");
        assert!(!saved.replay_enabled && !saved.system_audio_enabled && saved.mic_enabled);
        assert_eq!(saved.mic_device_id.as_deref(), Some("m1"));
        assert_eq!(saved.output_resolution, OutputResolution::P1080);
        assert_eq!(saved.quality_preset, "alta");
        assert_eq!((saved.target_fps, saved.target_bitrate_kbps), (60, 30_000));
    }

    #[test]
    fn new_takes_initial_source_from_config() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = small_config();
        config.capture_source_id = "window:desktop".to_string();
        let service = EngineService::new(config, dir.path()).unwrap();
        assert_eq!(service.active_source().source_id, "window:desktop");
    }

    fn shared_service(dir: &Path) -> Arc<tokio::sync::Mutex<EngineService>> {
        let mut service = EngineService::new(small_config(), dir).unwrap();
        service.start_replay().unwrap();
        for _ in 0..10 {
            service.record_tick();
        }
        Arc::new(tokio::sync::Mutex::new(service))
    }

    #[tokio::test]
    async fn shared_saves_keep_the_lock_free_and_run_one_by_one() {
        let dir = tempfile::tempdir().unwrap();
        let service = shared_service(dir.path());
        let saves: Vec<_> = (0..2)
            .map(|i| {
                let service = Arc::clone(&service);
                tokio::spawn(async move { save_shared(&service, &format!("s{i}"), 5, "ui").await })
            })
            .collect();
        // The pipeline forwarder keeps appending while the saves write.
        let appender = {
            let service = Arc::clone(&service);
            tokio::spawn(async move {
                for _ in 0..20 {
                    service.lock().await.record_tick();
                    tokio::task::yield_now().await;
                }
            })
        };
        appender.await.unwrap();
        for save in saves {
            save.await.unwrap().unwrap();
        }
        let guard = service.lock().await;
        let status = guard.status();
        assert_eq!(status.clips_saved, 2);
        assert_eq!(guard.state, EngineState::Capturing);
        assert!(part_files(dir.path()).is_empty());
    }

    #[tokio::test]
    async fn job_write_needs_no_lock_and_survives_a_stop() {
        let dir = tempfile::tempdir().unwrap();
        let service = shared_service(dir.path());
        let job = service.lock().await.prepare_save("x", 5, "ui").unwrap();
        // Lock is free during the write phase.
        let writer = tokio::spawn(job.write());
        {
            let mut guard = service.try_lock().expect("lock must be free while writing");
            assert_eq!(guard.state, EngineState::Saving);
            guard.record_tick();
            guard.stop_capture().unwrap();
        }
        let outcome = writer.await.unwrap();
        let saved = service.lock().await.finish_save(outcome).unwrap();
        assert!(saved.path.exists());
        // Stopped mid-save: finishing must not force the state back to Capturing.
        assert_eq!(service.lock().await.state, EngineState::Ready);
    }

    #[tokio::test]
    async fn failed_prepare_restores_the_state() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.start_replay().unwrap(); // empty buffer
        assert!(service.prepare_save("x", 5, "ui").is_err());
        assert_eq!(service.state, EngineState::Capturing);
        assert!(service.status().last_save_error.is_some());
    }
}
