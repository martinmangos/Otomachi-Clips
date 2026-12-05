//! Export a shared replay snapshot. File I/O never holds the live service lock.

use std::sync::Arc;

use tokio::sync::Mutex;

use super::*;

type Packets = Vec<Arc<CompressedPacket>>;

#[derive(Clone, Copy)]
pub(super) struct ExportUsage {
    pub(super) packets: usize,
    pub(super) packet_bytes: usize,
    pub(super) index_bytes: usize,
}

struct ExportJob {
    video: Packets,
    mp4: Option<Mp4Job>,
    codec_config: Vec<u8>,
    clip_path: PathBuf,
    media_path: PathBuf,
    metadata: ClipMetadata,
    duration_seconds: f64,
    thumbnail: Option<crate::thumbnail::Thumbnail>,
    storage: StorageManager,
}

struct Mp4Job {
    resolution: (u32, u32),
    codec: Codec,
    video_packets: usize,
    audio: Option<(AudioTrackConfig, Packets)>,
}

impl ExportJob {
    fn usage(&self) -> ExportUsage {
        let audio = self
            .mp4
            .as_ref()
            .and_then(|mp4| mp4.audio.as_ref())
            .map(|(_, packets)| packets);
        let packet_bytes =
            |packets: &Packets| packets.iter().map(|p| p.shared_bytes()).sum::<usize>();
        ExportUsage {
            packets: self.video.len() + audio.map_or(0, Vec::len),
            packet_bytes: packet_bytes(&self.video) + audio.map_or(0, packet_bytes),
            index_bytes: (self.video.capacity() + audio.map_or(0, Vec::capacity))
                * std::mem::size_of::<Arc<CompressedPacket>>(),
        }
    }

    fn write_files(&self) -> Result<(), OtomachiError> {
        let dir = self
            .clip_path
            .parent()
            .ok_or_else(|| OtomachiError::Storage("clip folder missing".into()))?;
        let video_bytes = self
            .video
            .iter()
            .map(|p| p.data.len() as u64 + CLIP_PACKET_OVERHEAD)
            .sum();
        let copies = if self.mp4.is_some() { 2 } else { 1 };
        ensure_clip_space(dir, required_clip_bytes(video_bytes, copies))?;
        write_clip_file(&self.clip_path, &self.video, &self.codec_config)?;
        if let Some(mp4) = &self.mp4 {
            let (width, height) = mp4.resolution;
            let result = write_mp4_file(
                &self.media_path,
                width,
                height,
                mp4.codec,
                &self.codec_config,
                &self.video[..mp4.video_packets],
                mp4.audio
                    .as_ref()
                    .map(|(config, frames)| (config, frames.as_slice())),
            );
            if result.is_err() {
                remove_quiet(&self.clip_path);
            }
            result?;
        }
        Ok(())
    }

    async fn execute(self) -> Result<SavedClip, OtomachiError> {
        let job = Arc::new(self);
        let files = Arc::clone(&job);
        tokio::task::spawn_blocking(move || files.write_files())
            .await
            .map_err(|e| OtomachiError::Storage(e.to_string()))??;
        if let Err(e) = job.storage.save_clip(job.metadata.clone()).await {
            remove_quiet(&job.clip_path);
            if job.media_path != job.clip_path {
                remove_quiet(&job.media_path);
            }
            return Err(e);
        }
        let saved = SavedClip {
            id: job.metadata.id.clone(),
            path: job.media_path.clone(),
            packet_count: job.video.len(),
            duration_seconds: job.duration_seconds,
        };
        if let Some(thumb) = job.thumbnail.as_ref() {
            let thumb = thumb.clone();
            let path = crate::thumbnail::thumbnail_path(&saved.path);
            let written = tokio::task::spawn_blocking(move || {
                crate::thumbnail::write_thumbnail(&path, &thumb)
            })
            .await;
            if !matches!(&written, Ok(Ok(()))) {
                warn!(?written, "cannot write the clip thumbnail");
            }
        }
        Ok(saved)
    }
}

impl EngineService {
    pub(super) fn reported_state(&self) -> EngineState {
        if self.is_recording() && self.active_export.is_some() {
            EngineState::Saving
        } else {
            self.state
        }
    }

    /// A save submitted through IPC or the global hotkey. Waiters own no
    /// snapshot. A single export can retain packets beyond the live window.
    pub(crate) async fn save_shared(
        shared: &Mutex<Self>,
        name: &str,
        seconds: Option<u32>,
        source: &str,
    ) -> Result<SavedClip, OtomachiError> {
        let slot = Arc::clone(&shared.lock().await.save_slot);
        let _permit = slot
            .acquire_owned()
            .await
            .map_err(|_| OtomachiError::Storage("El guardado ya se está cerrando".into()))?;
        let result = shared.lock().await.prepare_export(name, seconds);
        let result = run_export(result).await;
        shared.lock().await.finish_export(source, &result);
        result
    }

    /// Waits for accepted saves, then rejects further ones during shutdown.
    pub(crate) async fn close_saves(shared: &Mutex<Self>) {
        let slot = Arc::clone(&shared.lock().await.save_slot);
        if let Ok(_permit) = slot.acquire().await {
            slot.close();
        }
    }

    /// Save a replay directly when the caller owns the whole service.
    pub async fn save_replay(
        &mut self,
        name: &str,
        seconds: u32,
    ) -> Result<SavedClip, OtomachiError> {
        self.save_replay_from(name, seconds, "ui").await
    }

    /// Quick save of the configured replay duration.
    pub async fn save_quick(&mut self, source: &str) -> Result<SavedClip, OtomachiError> {
        self.save_replay_from(source, self.config.replay_duration_seconds, source)
            .await
    }

    /// Save and update the counters and the last result for the dashboard.
    pub async fn save_replay_from(
        &mut self,
        name: &str,
        seconds: u32,
        source: &str,
    ) -> Result<SavedClip, OtomachiError> {
        let result = run_export(self.prepare_export(name, Some(seconds))).await;
        self.finish_export(source, &result);
        result
    }

    fn prepare_export(
        &mut self,
        name: &str,
        seconds: Option<u32>,
    ) -> Result<ExportJob, OtomachiError> {
        let now = Timestamp::now();
        self.expire_replay(now);
        if self.replay.is_empty() && self.retired.is_none() {
            return Err(OtomachiError::Replay(
                "replay buffer is empty; start a capture session first".to_owned(),
            ));
        }
        let limit = self.config.replay_duration_seconds;
        let seconds = seconds.unwrap_or(limit).clamp(1, limit);
        let start = now.saturating_sub(Timestamp::from_nanos(u64::from(seconds) * 1_000_000_000));
        let (packets, stream) = self.clip_window(start, now)?;
        let (Some(first), Some(last)) = (packets.first(), packets.last()) else {
            return Err(OtomachiError::Replay(
                "no keyframe in the requested range yet; try again in a moment".to_owned(),
            ));
        };
        let created_ns = now.as_nanos();
        let clip_path = self
            .output_dir
            .join(format!("{created_ns}_{}.clip", sanitize_name(name)));
        let mp4 = self.prepare_mp4(stream, &packets)?;
        let path = if mp4.is_some() {
            clip_path.with_extension("mp4")
        } else {
            clip_path.clone()
        };
        let duration_ns = last
            .pts
            .saturating_add(i64::try_from(last.duration.as_nanos()).unwrap_or(i64::MAX))
            .saturating_sub(first.pts);
        let metadata = ClipMetadata {
            id: format!("{created_ns:x}"),
            start_timestamp: first.timestamp.as_nanos(),
            end_timestamp: last.timestamp.as_nanos(),
            file_path: path.to_string_lossy().into_owned(),
            resolution: stream.map_or_else(
                || self.config.encoding_resolution.clone(),
                |s| format!("{}x{}", s.resolution.0, s.resolution.1),
            ),
            fps: self.config.target_fps,
            bitrate_kbps: self.config.target_bitrate_kbps,
            quality_preset: self.config.quality_preset.clone(),
            created_at: created_ns,
        };
        let job = ExportJob {
            codec_config: stream
                .and_then(|s| s.codec_config.clone())
                .unwrap_or_default(),
            video: packets,
            mp4,
            clip_path,
            media_path: path,
            metadata,
            duration_seconds: duration_ns.max(0) as f64 / 1e9,
            thumbnail: self.last_thumbnail.clone(),
            storage: self.storage.clone(),
        };
        self.active_export = Some(job.usage());
        Ok(job)
    }

    fn prepare_mp4(
        &self,
        stream: Option<&StreamDescription>,
        packets: &Packets,
    ) -> Result<Option<Mp4Job>, OtomachiError> {
        if !self.real_pipeline {
            return Ok(None);
        }
        let description = stream.ok_or_else(|| {
            OtomachiError::Media("stream resolution unknown; cannot write MP4".into())
        })?;
        let (video, audio) = self.av_window(packets);
        if audio.is_empty() && self.audio_config.is_some() {
            warn!("no audio frames in the clip window; writing a video-only MP4");
        }
        Ok(Some(Mp4Job {
            resolution: description.resolution,
            codec: description.codec,
            video_packets: video.len(),
            audio: self
                .audio_config
                .clone()
                .filter(|_| !audio.is_empty())
                .map(|config| (config, audio)),
        }))
    }

    fn finish_export(&mut self, source: &str, result: &Result<SavedClip, OtomachiError>) {
        self.active_export = None;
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
                    source: source.to_owned(),
                });
                self.last_save_error = None;
                info!(clip = %saved.id, packets = saved.packet_count, path = %saved.path.display(), "replay saved");
            }
            Err(err) => {
                warn!("replay save failed: {err}");
                self.last_save_error = Some(err.to_string());
            }
        }
    }
}

async fn run_export(job: Result<ExportJob, OtomachiError>) -> Result<SavedClip, OtomachiError> {
    job?.execute().await
}

#[cfg(test)]
mod tests;
