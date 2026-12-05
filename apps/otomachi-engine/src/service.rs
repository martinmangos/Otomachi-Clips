//! Engine service: state machine, replay buffer, clip persistence and the
//! data needed by the IPC layer.
//!
//! The capture/encode pipeline currently feeds the buffer with simulated
//! packets. The Windows Graphics Capture and Media Foundation backends will
//! replace [`EngineService::record_tick`] in M1/M2 without changing the IPC
//! contract.

mod capture;
mod clip_files;
mod devices;
mod events;
mod generations;
mod gpu;
mod recovery;
mod recovery_steps;
mod replay_window;
mod save;
mod settings;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use otomachi_common::{
    ClipMetadata, Codec, ConfigError, EngineConfig, EngineState, GpuPreference, OtomachiError,
    OutputResolution, TransitionError, normalize_quality_preset, preset_params,
};
use otomachi_ipc::{
    AudioDeviceEntry, CaptureGpu, CaptureSourceInfo, EncoderEntry, EncoderStatus, EngineStatus,
    LastClip, SettingsPatch, SourceKind,
};
use otomachi_media::{AudioTrackConfig, Mp4Writer};
use otomachi_replay::{CompressedPacket, EvictionPolicy, ReplayBuffer, Timestamp};
use otomachi_storage::StorageManager;
use tracing::{error, info, warn};

use crate::capabilities::{CapabilityState, CodecRecord};
use crate::hotkey::{HotkeyBinding, HotkeyError, parse_combo};
use crate::pipeline::{CaptureRunner, PipelineEvent};
use generations::{RetiredStream, StreamDescription, keep_longer, video_duration};

pub use clip_files::trim_to_first_keyframe;
use clip_files::*;
use devices::*;
pub use gpu::GpuView;
use recovery::Recovery;
pub use recovery::{
    DYNAMIC_RETRY_DELAY, RECOVERY_BACKOFF, RECOVERY_STREAM_TIMEOUT, RecoveryRetry, recovery_delay,
};

/// Upper bound of AAC frames per second (48 kHz / 1024 = 46.9). Sizes the audio ring.
const AAC_FRAMES_PER_SECOND_MAX: usize = 50;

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

/// The active capture source as reported by `GetActiveSource`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSource {
    pub source_id: String,
    /// Resolution of the encoded stream; 0x0 until the first frame.
    pub width: u32,
    pub height: u32,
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
    /// Description of the current encoded stream (real pipeline only).
    stream: Option<StreamDescription>,
    /// The previous, incompatible stream's packets, while still savable.
    retired: Option<RetiredStream>,
    /// Latest frame copy from the pipeline; becomes the clip's thumbnail.
    last_thumbnail: Option<crate::thumbnail::Thumbnail>,
    /// AAC track of the current pipeline, once its audio stream started.
    audio_config: Option<AudioTrackConfig>,
    /// Encoder of the current stream: (backend name, is hardware).
    encoder: Option<(String, bool)>,
    /// Reason of the last fatal error; cleared when the pipeline restarts.
    last_error: Option<String>,
    /// Automatic recovery in progress (see [`RECOVERY_BACKOFF`]).
    recovery: Option<Recovery>,
    /// Bumped on every scheduled retry and on cancel; a retry with another token is stale.
    recovery_token: u64,
    /// A retry planned while answering a request, for the server to run.
    pending_retry: Option<RecoveryRetry>,
    /// Owner of the real capture pipeline (`attach_capture_runner`).
    runner: Option<Box<dyn CaptureRunner>>,
    /// File that receives the config after successful IPC changes. `None`
    /// disables saving (see [`Self::set_config_path`]).
    config_path: Option<PathBuf>,
    /// Video encoder enumeration; replaced in tests.
    list_encoders: fn() -> Vec<EncoderEntry>,
    /// What the capability probe knows about this PC (ADR-033).
    capabilities: CapabilityState,
    /// Audio endpoint enumeration; replaced in tests.
    list_audio_devices: fn() -> Vec<AudioDeviceEntry>,
    /// Owner of the global save hotkey (`None` in simulated tests).
    hotkey: Option<Box<dyn HotkeyBinding>>,
    /// Clips saved since start (monotonic).
    clips_saved: u64,
    last_clip: Option<LastClip>,
    last_save_error: Option<String>,
    /// One export can hold compressed data after its window has rolled over.
    save_slot: std::sync::Arc<tokio::sync::Semaphore>,
    active_export: Option<save::ExportUsage>,
    resume_after_sleep: bool,
    /// Non-fatal pipeline warning (`PipelineEvent::Warning`); never enters recovery.
    last_warning: Option<String>,
    /// The GPU recording, on a PC with two (ADR-053).
    capture_gpu: Option<CaptureGpu>,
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
            stream: None,
            retired: None,
            last_thumbnail: None,
            audio_config: None,
            encoder: None,
            last_error: None,
            recovery: None,
            recovery_token: 0,
            pending_retry: None,
            runner: None,
            config_path: None,
            list_encoders: real_encoders,
            capabilities: CapabilityState::Unknown,
            list_audio_devices: real_audio_devices,
            hotkey: None,
            clips_saved: 0,
            last_clip: None,
            last_save_error: None,
            save_slot: std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
            active_export: None,
            resume_after_sleep: false,
            last_warning: None,
            capture_gpu: None,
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
            state: self.reported_state().as_str().to_string(),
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
                .and(self.stream.as_ref())
                .map(|s| s.codec.as_str().to_string()),
            hotkey: self
                .active_hotkey()
                .map_or_else(|| self.config.hotkey_save.clone(), str::to_string),
            hotkey_registered: self.active_hotkey().is_some(),
            clips_saved: self.clips_saved,
            last_clip: self.last_clip.clone(),
            last_save_error: self.last_save_error.clone(),
            warning: self.last_warning.clone(),
            capture_gpu: self.capture_gpu.clone(),
        }
    }

    fn active_hotkey(&self) -> Option<&str> {
        self.hotkey.as_ref().and_then(|h| h.active())
    }

    /// The newest frame of `source_id` when it is what is being recorded.
    #[must_use]
    pub fn live_thumbnail(&self, source_id: &str) -> Option<crate::thumbnail::Thumbnail> {
        let live = self.state == EngineState::Capturing && source_id == self.capture_source_id;
        live.then(|| self.last_thumbnail.clone()).flatten()
    }

    /// Whether real devices are captured (not the simulated mode).
    #[must_use]
    pub const fn has_real_pipeline(&self) -> bool {
        self.real_pipeline
    }

    /// Audio endpoints (outputs and microphones). Empty in simulated mode.
    pub fn audio_devices(&self) -> Vec<AudioDeviceEntry> {
        if self.real_pipeline {
            (self.list_audio_devices)()
        } else {
            Vec::new()
        }
    }

    /// Records what is known about this PC's encoders. A measured result also
    /// guides the pipelines started from now on.
    pub fn set_capabilities(&mut self, state: CapabilityState) {
        if let (CapabilityState::Known(capabilities), Some(runner)) = (&state, self.runner.as_mut())
        {
            runner.set_capabilities(capabilities);
        }
        self.capabilities = state;
    }

    /// Video encoders offered to the UI, per codec.
    ///
    /// With the real pipeline these are the MFTs on this PC, replaced by what
    /// the capability probe measured once it has; otherwise (simulated mode) a
    /// fixed H.264 entry, like the placeholder sources.
    pub fn encoders(&self) -> Vec<EncoderEntry> {
        if self.real_pipeline {
            describe_encoders((self.list_encoders)(), &self.capabilities)
        } else {
            vec![EncoderEntry {
                codec: Codec::H264.as_str().to_string(),
                name: "Simulated H.264 encoder".to_string(),
                hardware: false,
                status: EncoderStatus::Untested,
                fps_1080p: None,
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
            hotkey: self.config.hotkey_save.clone(),
            replay_enabled: self.config.replay_enabled,
            system_audio_enabled: self.config.system_audio_enabled,
            mic_enabled: self.config.mic_enabled,
            mic_device_id: self.config.mic_device_id.clone(),
            output_resolution: self.config.output_resolution.as_str().to_string(),
            quality_preset: self.config.quality_preset.clone(),
            capture_gpu: self.config.capture_gpu.as_str().to_string(),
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
        placeholder_sources()
    }
}

fn replay_capacity(config: &EngineConfig) -> usize {
    // At least a few seconds of packets even for tiny test configs.
    (config.replay_duration_seconds as usize)
        .saturating_mul(config.target_fps as usize)
        .max(30)
}

/// Audio ring capacity: the replay window at the AAC frame rate, plus headroom.
fn audio_capacity(config: &EngineConfig) -> usize {
    (config.replay_duration_seconds as usize)
        .saturating_mul(AAC_FRAMES_PER_SECOND_MAX)
        .saturating_add(64)
}

#[cfg(test)]
mod tests;
