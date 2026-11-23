//! Engine service: state machine, replay buffer, clip persistence and the
//! data needed by the IPC layer.
//!
//! The capture/encode pipeline currently feeds the buffer with simulated
//! packets. The Windows Graphics Capture and Media Foundation backends will
//! replace [`EngineService::record_tick`] in M1/M2 without changing the IPC
//! contract.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clipcore_common::{ClipCoreError, ClipMetadata, EngineConfig, EngineState, TransitionError};
use clipcore_ipc::{CaptureSourceInfo, EngineStatus, SourceKind};
use clipcore_media::Mp4Writer;
use clipcore_replay::{CompressedPacket, EvictionPolicy, ReplayBuffer, Timestamp};
use clipcore_storage::StorageManager;
use tracing::{error, info, warn};

use crate::pipeline::{CaptureRunner, PipelineEvent};

/// Size of a simulated compressed frame (2 KiB). Real H.264 packets will vary.
const SIMULATED_PACKET_BYTES: usize = 2048;

/// A clip that was written to disk and registered in the library.
#[derive(Debug, Clone)]
pub struct SavedClip {
    pub id: String,
    pub path: PathBuf,
    pub packet_count: usize,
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
    storage: StorageManager,
    output_dir: PathBuf,
    frame_index: u64,
    /// True when a real capture/encode pipeline feeds this service
    /// (`handle_pipeline_event`) instead of `record_tick`.
    real_pipeline: bool,
    capture_source_id: String,
    /// SPS/PPS of the current encoded stream (real pipeline only).
    codec_config: Option<Vec<u8>>,
    /// Resolution of the current encoded stream (real pipeline only).
    stream_resolution: Option<(u32, u32)>,
    /// Owner of the real capture pipeline (`attach_capture_runner`).
    runner: Option<Box<dyn CaptureRunner>>,
    /// File that receives the config after successful IPC changes. `None`
    /// disables saving (see [`Self::set_config_path`]).
    config_path: Option<PathBuf>,
}

impl EngineService {
    /// Create a service with a replay buffer sized from the config.
    pub fn new(config: EngineConfig, output_dir: impl AsRef<Path>) -> Result<Self, ClipCoreError> {
        config.validate()?;

        let capture_source_id = config.capture_source_id.clone();
        let output_dir = output_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&output_dir).map_err(|e| {
            ClipCoreError::Storage(format!(
                "failed to create clip directory {}: {e}",
                output_dir.display()
            ))
        })?;

        let db_path = output_dir.join("clips.db");
        let db_path_str = db_path.to_str().ok_or_else(|| {
            ClipCoreError::Storage(format!("invalid database path: {}", db_path.display()))
        })?;
        let storage = StorageManager::new(db_path_str)?;

        let capacity = replay_capacity(&config);
        let replay = ReplayBuffer::new(capacity, EvictionPolicy::Fifo)
            .map_err(|e| ClipCoreError::Replay(e.to_string()))?;

        Ok(Self {
            config,
            state: EngineState::Stopped,
            replay,
            storage,
            output_dir,
            frame_index: 0,
            real_pipeline: false,
            capture_source_id,
            codec_config: None,
            stream_resolution: None,
            runner: None,
            config_path: None,
        })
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

    /// Gives the service control of the real capture pipeline and enables
    /// real-pipeline mode. The pipeline starts with the next [`Self::set_source`]
    /// (or [`Self::reconfigure`]).
    pub fn attach_capture_runner(&mut self, runner: Box<dyn CaptureRunner>) {
        self.real_pipeline = true;
        self.runner = Some(runner);
    }

    /// Generation of the running pipeline; 0 when no runner is attached.
    /// Pipeline events tagged with any other generation are stale.
    pub fn capture_generation(&self) -> u64 {
        self.runner.as_ref().map_or(0, |r| r.generation())
    }

    /// Stops the real capture pipeline (process shutdown). Idempotent.
    pub fn shutdown_capture(&mut self) {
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
    pub fn set_source(&mut self, source_id: &str) -> Result<(), ClipCoreError> {
        if self.state == EngineState::Failed {
            return Err(ClipCoreError::State(TransitionError {
                from: self.state,
                to: EngineState::Ready,
            }));
        }
        let source_id = source_id.trim();
        if source_id.is_empty() {
            return Err(ClipCoreError::Capture("source id is empty".into()));
        }

        if self.real_pipeline {
            let (fps, bitrate) = (self.config.target_fps, self.config.target_bitrate_kbps);
            self.restart_pipeline(source_id, fps, bitrate)?;
        } else if !self.sources().iter().any(|s| s.id == source_id) {
            return Err(ClipCoreError::Capture(format!(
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
    ) -> Result<bool, ClipCoreError> {
        match self.runner.as_mut() {
            Some(runner) => runner.restart(source_id, fps, bitrate_kbps).map(|()| true),
            None => Ok(false),
        }
    }

    /// Forgets the state of the previous encoded stream and drops its packets.
    fn reset_stream(&mut self) {
        self.replay.clear();
        self.stream_resolution = None;
        self.codec_config = None;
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
        }
    }

    /// Configuration in the shape expected by the IPC protocol.
    pub fn ipc_config(&self) -> clipcore_ipc::EngineConfig {
        clipcore_ipc::EngineConfig {
            target_fps: self.config.target_fps,
            target_bitrate_kbps: self.config.target_bitrate_kbps,
            replay_duration_seconds: self.config.replay_duration_seconds,
            output_path: self.output_dir.to_string_lossy().into_owned(),
            capture_source_id: self.capture_source_id.clone(),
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
                id: "application:clipcore".to_string(),
                name: "ClipCore (self-test)".to_string(),
                kind: SourceKind::Application,
                resolution: None,
            },
        ]
    }

    /// Start (or resume) replay capture. Idempotent while already capturing.
    pub fn start_replay(&mut self) -> Result<(), ClipCoreError> {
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
                self.transition(EngineState::Ready)?;
            }
            EngineState::Initializing | EngineState::Failed => {
                return Err(ClipCoreError::State(TransitionError {
                    from: self.state,
                    to: EngineState::Capturing,
                }));
            }
        }

        self.transition(EngineState::Capturing)?;
        info!(
            fps = self.config.target_fps,
            duration_s = self.config.replay_duration_seconds,
            "replay capture started"
        );
        Ok(())
    }

    /// Stop replay capture but keep the process and buffer alive.
    pub fn stop_capture(&mut self) -> Result<(), ClipCoreError> {
        match self.state {
            EngineState::Capturing => {
                self.transition(EngineState::Ready)?;
                info!("replay capture stopped");
            }
            EngineState::Ready | EngineState::Stopped => {}
            EngineState::Saving => {
                self.transition(EngineState::Capturing)?;
                self.transition(EngineState::Ready)?;
            }
            EngineState::Reconfiguring | EngineState::Recovering => {
                self.transition(EngineState::Ready)?;
            }
            EngineState::Initializing | EngineState::Failed => {
                return Err(ClipCoreError::State(TransitionError {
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

    /// Apply an event produced by the real capture/encode pipeline.
    ///
    /// Packets are appended only while recording; `Fatal` moves the engine to
    /// `Failed` (when the state machine allows it).
    pub fn handle_pipeline_event(&mut self, event: PipelineEvent) {
        match event {
            PipelineEvent::Stream(info) => {
                let resolution = (info.width, info.height);
                if self.stream_resolution.is_some_and(|r| r != resolution) {
                    warn!(
                        ?resolution,
                        "stream resolution changed; clearing replay buffer"
                    );
                    self.replay.clear();
                }
                info!(
                    width = info.width,
                    height = info.height,
                    backend = %info.backend,
                    codec_config_bytes = info.codec_config.as_ref().map_or(0, Vec::len),
                    "encoded stream started"
                );
                self.stream_resolution = Some(resolution);
                self.codec_config = info.codec_config;
            }
            PipelineEvent::Packet(packet) => {
                if !self.is_recording() {
                    return;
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
                    return;
                }
                let usage = if self.replay.capacity() == 0 {
                    0.0
                } else {
                    (self.replay.len() as f64 / self.replay.capacity() as f64) * 100.0
                };
                self.config.performance_governor.update(usage);
            }
            PipelineEvent::Fatal(message) => self.fail(&message),
        }
    }

    /// Move to `Failed` after a fatal error, respecting the state machine.
    pub fn fail(&mut self, reason: &str) {
        error!(reason, "fatal engine error");
        match self.transition(EngineState::Failed) {
            Ok(()) => {}
            Err(err) => warn!("cannot enter Failed from {}: {err}", self.state.as_str()),
        }
    }

    /// Save the last `duration_seconds` of the buffer and register it in the
    /// library. Real pipeline: writes `.clip` + `.mp4` and returns the `.mp4`
    /// path. Simulated: writes only the `.clip`.
    pub async fn save_replay(
        &mut self,
        name: &str,
        duration_seconds: u32,
    ) -> Result<SavedClip, ClipCoreError> {
        let was_capturing = self.is_recording();
        if was_capturing {
            self.transition(EngineState::Saving)?;
        }

        let result = self.save_replay_inner(name, duration_seconds).await;

        if was_capturing {
            self.transition(EngineState::Capturing)?;
        }

        result
    }

    async fn save_replay_inner(
        &mut self,
        name: &str,
        duration_seconds: u32,
    ) -> Result<SavedClip, ClipCoreError> {
        if self.replay.is_empty() {
            return Err(ClipCoreError::Replay(
                "replay buffer is empty; start a capture session first".to_string(),
            ));
        }

        let requested = duration_seconds.clamp(1, self.config.replay_duration_seconds);
        let end = Timestamp::now();
        let start = end.saturating_sub(Timestamp::from_nanos(u64::from(requested) * 1_000_000_000));

        let export = self
            .replay
            .snapshot(start, end)
            .map_err(|e| ClipCoreError::Replay(e.to_string()))?;

        let created_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or_default();
        let safe_name = sanitize_name(name);
        let file_name = format!("{created_ns}_{safe_name}.clip");
        let file_path = self.output_dir.join(&file_name);

        // ADR-008: a clip must start at a keyframe.
        let packets = trim_to_first_keyframe(export.packets);
        if packets.is_empty() {
            return Err(ClipCoreError::Replay(
                "no keyframe in the requested range yet; try again in a moment".to_string(),
            ));
        }

        let codec_config = self.codec_config.as_deref().unwrap_or(&[]);
        write_clip_file(&file_path, &packets, codec_config)?;

        // The playable export is MP4 (same stem). Simulated packets are not
        // decodable H.264, so that mode has no MP4 and keeps the `.clip`.
        let media_path = if self.real_pipeline {
            let (width, height) = self.stream_resolution.ok_or_else(|| {
                ClipCoreError::Media("stream resolution unknown; cannot write MP4".into())
            })?;
            let mp4_path = file_path.with_extension("mp4");
            write_mp4_file(&mp4_path, width, height, codec_config, &packets)?;
            mp4_path
        } else {
            file_path.clone()
        };

        let resolution = self.stream_resolution.map_or_else(
            || self.config.encoding_resolution.clone(),
            |(w, h)| format!("{w}x{h}"),
        );

        let metadata = ClipMetadata {
            id: format!("{created_ns:x}"),
            start_timestamp: packets.first().map_or(0, |p| p.timestamp.as_nanos()),
            end_timestamp: packets.last().map_or(0, |p| p.timestamp.as_nanos()),
            file_path: media_path.to_string_lossy().into_owned(),
            resolution,
            fps: self.config.target_fps,
            bitrate_kbps: self.config.target_bitrate_kbps,
            quality_preset: self.config.quality_preset.clone(),
            created_at: created_ns,
        };

        self.storage.save_clip(metadata.clone()).await?;
        info!(
            clip = %metadata.id,
            packets = packets.len(),
            path = %media_path.display(),
            "replay saved"
        );

        Ok(SavedClip {
            id: metadata.id,
            path: media_path,
            packet_count: packets.len(),
        })
    }

    /// Apply new FPS/bitrate settings at runtime.
    ///
    /// With the real pipeline the encoder runs with fixed settings, so the
    /// pipeline is restarted with the new values and the buffer is cleared
    /// (the new stream restarts its timestamps). On failure the previous
    /// settings and pipeline stay in place.
    pub fn reconfigure(&mut self, fps: u32, bitrate_kbps: u32) -> Result<(), ClipCoreError> {
        if fps == 0 || fps > 240 {
            return Err(ClipCoreError::Config(
                clipcore_common::ConfigError::InvalidFps(fps),
            ));
        }
        if bitrate_kbps < 1000 {
            return Err(ClipCoreError::Config(
                clipcore_common::ConfigError::BitrateTooLow(bitrate_kbps),
            ));
        }

        let was_capturing = self.is_recording();
        if was_capturing {
            self.transition(EngineState::Reconfiguring)?;
        }

        let source_id = self.capture_source_id.clone();
        match self.restart_pipeline(&source_id, fps, bitrate_kbps) {
            Ok(restarted) => {
                if restarted {
                    self.reset_stream();
                }
            }
            Err(err) => {
                if was_capturing {
                    self.transition(EngineState::Capturing)?;
                }
                return Err(err);
            }
        }

        self.config.target_fps = fps;
        self.config.target_bitrate_kbps = bitrate_kbps;

        if was_capturing {
            self.transition(EngineState::Capturing)?;
        }

        info!(fps, bitrate_kbps, "engine reconfigured");
        Ok(())
    }

    fn transition(&mut self, target: EngineState) -> Result<(), ClipCoreError> {
        self.state.try_transition(target)?;
        self.state = target;
        Ok(())
    }
}

fn replay_capacity(config: &EngineConfig) -> usize {
    // At least a few seconds of packets even for tiny test configs.
    (config.replay_duration_seconds as usize)
        .saturating_mul(config.target_fps as usize)
        .max(30)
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

/// `.clip` container magic.
const CLIP_MAGIC: &[u8; 8] = b"CLIPCORE";
/// Current `.clip` format version (see docs/ARCHITECTURE.md).
const CLIP_VERSION: u32 = 2;

/// Drops everything before the first keyframe (ADR-008).
///
/// Returns an empty vector if there is no keyframe.
pub fn trim_to_first_keyframe(mut packets: Vec<CompressedPacket>) -> Vec<CompressedPacket> {
    match packets.iter().position(|p| p.is_keyframe) {
        Some(0) => packets,
        Some(i) => packets.split_off(i),
        None => Vec::new(),
    }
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
) -> Result<(), ClipCoreError> {
    let file = std::fs::File::create(path)
        .map_err(|e| ClipCoreError::Storage(format!("failed to create {}: {e}", path.display())))?;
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

    file.flush().map_err(storage_err)?;
    Ok(())
}

/// Writes the playable MP4 export of the clip. A partial file is removed on
/// failure so no broken `.mp4` is left in the library folder.
fn write_mp4_file(
    path: &Path,
    width: u32,
    height: u32,
    codec_config: &[u8],
    packets: &[CompressedPacket],
) -> Result<(), ClipCoreError> {
    let result = (|| -> Result<(), ClipCoreError> {
        let file = std::fs::File::create(path).map_err(|e| {
            ClipCoreError::Storage(format!("failed to create {}: {e}", path.display()))
        })?;
        let mut writer =
            Mp4Writer::new(std::io::BufWriter::new(file), width, height, codec_config)?;
        for packet in packets {
            writer.write_sample(
                &packet.data,
                packet.pts,
                packet.duration,
                packet.is_keyframe,
            )?;
        }
        writer.finish().map(drop)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(path);
    }
    result
}

fn storage_err(error: std::io::Error) -> ClipCoreError {
    ClipCoreError::Storage(error.to_string())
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

    #[tokio::test]
    async fn save_empty_buffer_fails() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(EngineConfig::default(), dir.path()).unwrap();
        let err = service.save_replay("empty", 10).await.unwrap_err();
        assert!(matches!(err, ClipCoreError::Replay(_)));
    }

    #[tokio::test]
    async fn reconfigure_validates_and_updates() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new(EngineConfig::default(), dir.path()).unwrap();

        assert!(service.reconfigure(144, 20_000).is_ok());
        assert_eq!(service.status().fps, 144);
        assert_eq!(service.status().bitrate_kbps, 20_000);

        assert!(service.reconfigure(0, 20_000).is_err());
        assert!(service.reconfigure(60, 10).is_err());
    }

    /// (source_id, fps, bitrate_kbps) of every accepted restart.
    type Calls = std::sync::Arc<std::sync::Mutex<Vec<(String, u32, u32)>>>;

    struct FakeRunner {
        calls: Calls,
        generation: u64,
        fail_source: Option<String>,
        fail_bitrate: Option<u32>,
    }

    impl CaptureRunner for FakeRunner {
        fn restart(
            &mut self,
            source_id: &str,
            fps: u32,
            bitrate_kbps: u32,
        ) -> Result<(), ClipCoreError> {
            if self.fail_source.as_deref() == Some(source_id)
                || self.fail_bitrate == Some(bitrate_kbps)
            {
                return Err(ClipCoreError::Capture(format!("refused {source_id}")));
            }
            self.calls
                .lock()
                .unwrap()
                .push((source_id.to_string(), fps, bitrate_kbps));
            self.generation += 1;
            Ok(())
        }
        fn generation(&self) -> u64 {
            self.generation
        }
        fn stop(&mut self) {}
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
        })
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
            &[("monitor:1".to_string(), 30, 16_000)]
        );
        assert_eq!(service.capture_generation(), 1);
        assert_eq!(service.ipc_config().capture_source_id, "monitor:1");

        assert!(service.set_source("window:99").is_err());
        assert_eq!(service.ipc_config().capture_source_id, "monitor:1");
        assert_eq!(service.capture_generation(), 1);
    }

    #[test]
    fn reconfigure_restarts_real_pipeline_and_keeps_state_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Calls::default();
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();
        service.attach_capture_runner(fake_runner(&calls, None, Some(1_234)));
        service.set_source("monitor:0").unwrap();
        service.start_replay().unwrap();

        service.reconfigure(60, 8_000).unwrap();
        assert_eq!(
            calls.lock().unwrap().last().unwrap(),
            &("monitor:0".to_string(), 60, 8_000)
        );
        assert_eq!(service.status().fps, 60);
        assert_eq!(service.state(), EngineState::Capturing);

        // Refused restart: settings unchanged, still capturing.
        assert!(service.reconfigure(30, 1_234).is_err());
        assert_eq!(service.status().fps, 60);
        assert_eq!(service.status().bitrate_kbps, 8_000);
        assert_eq!(service.state(), EngineState::Capturing);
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
    fn active_source_reports_stream_resolution() {
        use clipcore_encoder::EncodedPacket;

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
            codec_config: None,
            backend: "test".into(),
        }));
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

    #[test]
    fn trim_drops_leading_non_keyframes() {
        let v = vec![
            pkt(0, false, vec![1]),
            pkt(1, false, vec![2]),
            pkt(2, true, vec![3]),
            pkt(3, false, vec![4]),
        ];
        let t = trim_to_first_keyframe(v);
        assert_eq!(t.len(), 2);
        assert!(t[0].is_keyframe);
        assert_eq!(t[0].pts, 2);
        assert!(trim_to_first_keyframe(vec![pkt(0, false, vec![1])]).is_empty());
        assert_eq!(trim_to_first_keyframe(vec![pkt(0, true, vec![1])]).len(), 1);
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
        use clipcore_encoder::EncodedPacket;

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
            codec_config: Some(codec_config),
            backend: "test".into(),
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
        assert!(write_mp4_file(&path, 640, 360, &[0, 0, 0, 1, 0x65], &packets).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn persist_config_saves_live_settings_only_when_path_is_set() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        let mut service = EngineService::new(small_config(), dir.path()).unwrap();

        // No path configured: nothing is written.
        service.reconfigure(50, 9_000).unwrap();
        service.persist_config();
        assert!(!config_path.exists());

        service.set_config_path(Some(config_path.clone()));
        service.set_source("window:desktop").unwrap();
        service.reconfigure(60, 12_000).unwrap();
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

    #[test]
    fn new_takes_initial_source_from_config() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = small_config();
        config.capture_source_id = "window:desktop".to_string();
        let service = EngineService::new(config, dir.path()).unwrap();
        assert_eq!(service.active_source().source_id, "window:desktop");
    }
}
