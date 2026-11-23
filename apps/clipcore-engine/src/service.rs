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
use clipcore_replay::{CompressedPacket, EvictionPolicy, ReplayBuffer, Timestamp};
use clipcore_storage::StorageManager;
use tracing::{info, warn};

/// Size of a simulated compressed frame (2 KiB). Real H.264 packets will vary.
const SIMULATED_PACKET_BYTES: usize = 2048;

/// A clip that was written to disk and registered in the library.
#[derive(Debug, Clone)]
pub struct SavedClip {
    pub id: String,
    pub path: PathBuf,
    pub packet_count: usize,
}

/// Coordinates engine state, the replay buffer and clip persistence.
pub struct EngineService {
    config: EngineConfig,
    state: EngineState,
    replay: ReplayBuffer,
    storage: StorageManager,
    output_dir: PathBuf,
    frame_index: u64,
}

impl EngineService {
    /// Create a service with a replay buffer sized from the config.
    pub fn new(config: EngineConfig, output_dir: impl AsRef<Path>) -> Result<Self, ClipCoreError> {
        config.validate()?;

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
        })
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
            capture_source_id: "monitor:0".to_string(),
        }
    }

    /// Capture sources exposed to the UI.
    ///
    /// These are placeholders until the WGC/DXGI enumerator lands. The shape
    /// of the response already matches the final protocol.
    pub fn sources(&self) -> Vec<CaptureSourceInfo> {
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

    /// Save the last `duration_seconds` of the buffer as a `.clip` file and
    /// register it in the library.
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

        write_clip_file(&file_path, &export.packets)?;

        let metadata = ClipMetadata {
            id: format!("{created_ns:x}"),
            start_timestamp: export.packets.first().map_or(0, |p| p.timestamp.as_nanos()),
            end_timestamp: export.packets.last().map_or(0, |p| p.timestamp.as_nanos()),
            file_path: file_path.to_string_lossy().into_owned(),
            resolution: self.config.encoding_resolution.clone(),
            fps: self.config.target_fps,
            bitrate_kbps: self.config.target_bitrate_kbps,
            quality_preset: self.config.quality_preset.clone(),
            created_at: created_ns,
        };

        self.storage.save_clip(metadata.clone()).await?;
        info!(
            clip = %metadata.id,
            packets = export.packet_count,
            path = %file_path.display(),
            "replay saved"
        );

        Ok(SavedClip {
            id: metadata.id,
            path: file_path,
            packet_count: export.packet_count,
        })
    }

    /// Apply new FPS/bitrate settings at runtime.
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

fn write_clip_file(path: &Path, packets: &[CompressedPacket]) -> Result<(), ClipCoreError> {
    let mut file = std::fs::File::create(path)
        .map_err(|e| ClipCoreError::Storage(format!("failed to create {}: {e}", path.display())))?;

    file.write_all(b"CLIPCORE").map_err(storage_err)?;
    file.write_all(&1u32.to_le_bytes()).map_err(storage_err)?;
    file.write_all(&(packets.len() as u32).to_le_bytes())
        .map_err(storage_err)?;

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

    #[test]
    fn sanitize_name_is_safe() {
        assert_eq!(sanitize_name("my clip/../x"), "my_clip____x");
        assert_eq!(sanitize_name("***"), "clip");
        assert_eq!(sanitize_name(""), "clip");
    }
}
