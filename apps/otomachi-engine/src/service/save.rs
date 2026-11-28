//! Saving the replay as a clip.

use super::*;

/// The video of a clip and how to decode it.
struct ClipVideo {
    packets: Vec<CompressedPacket>,
    stream: Option<StreamDescription>,
}

impl ClipVideo {
    fn codec_config(&self) -> &[u8] {
        self.stream
            .as_ref()
            .and_then(|s| s.codec_config.as_deref())
            .unwrap_or(&[])
    }

    /// Seconds from the first frame to the end of the last one.
    fn duration_seconds(&self) -> f64 {
        let span_ns = match (self.packets.first(), self.packets.last()) {
            (Some(first), Some(last)) => last
                .pts
                .saturating_add(i64::try_from(last.duration.as_nanos()).unwrap_or(i64::MAX))
                .saturating_sub(first.pts),
            _ => 0,
        };
        span_ns.max(0) as f64 / 1e9
    }
}

impl EngineService {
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

    /// Hotkey / tray / UI quick save: the full configured replay duration.
    pub async fn save_quick(&mut self, source: &str) -> Result<SavedClip, OtomachiError> {
        let seconds = self.config.replay_duration_seconds;
        self.save_replay_from(source, seconds, source).await
    }

    /// [`Self::save_replay`] that also updates `clips_saved`, `last_clip` and
    /// `last_save_error` for the status. `source` is `"hotkey"`, `"tray"` or
    /// `"ui"`; anything else counts as `"ui"`.
    pub async fn save_replay_from(
        &mut self,
        name: &str,
        duration_seconds: u32,
        source: &str,
    ) -> Result<SavedClip, OtomachiError> {
        let result = self.save_replay_tracked(name, duration_seconds).await;
        match &result {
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
        result
    }

    async fn save_replay_tracked(
        &mut self,
        name: &str,
        duration_seconds: u32,
    ) -> Result<SavedClip, OtomachiError> {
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
    ) -> Result<SavedClip, OtomachiError> {
        let video = self.requested_video(duration_seconds)?;
        let created_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or_default();
        let file_name = format!("{created_ns}_{}.clip", sanitize_name(name));
        let media_path = self.write_clip(&self.output_dir.join(file_name), &video)?;
        self.write_thumbnail(&media_path);
        self.register_clip(created_ns, &media_path, &video).await?;
        Ok(SavedClip {
            id: format!("{created_ns:x}"),
            path: media_path,
            packet_count: video.packets.len(),
            duration_seconds: video.duration_seconds(),
        })
    }

    /// The video of the last `duration_seconds`, capped to the replay length.
    fn requested_video(&mut self, duration_seconds: u32) -> Result<ClipVideo, OtomachiError> {
        if self.replay.is_empty() && self.retired.is_none() {
            return Err(OtomachiError::Replay(
                "replay buffer is empty; start a capture session first".to_string(),
            ));
        }
        let requested = duration_seconds.clamp(1, self.config.replay_duration_seconds);
        let end = Timestamp::now();
        let start = end.saturating_sub(Timestamp::from_nanos(u64::from(requested) * 1_000_000_000));
        let (packets, stream) = self.clip_window(start, end)?;
        if packets.is_empty() {
            return Err(OtomachiError::Replay(
                "no keyframe in the requested range yet; try again in a moment".to_string(),
            ));
        }
        Ok(ClipVideo { packets, stream })
    }

    /// Writes `clip_path` and, with the real pipeline, its playable MP4 (same
    /// stem). Returns the path of the playable file. Nothing is left on error.
    /// Simulated packets are not decodable H.264, so that mode keeps the `.clip`.
    fn write_clip(&self, clip_path: &Path, video: &ClipVideo) -> Result<PathBuf, OtomachiError> {
        // Fail before writing anything when the volume cannot hold the clip:
        // the `.clip` and the `.mp4` are written back to back.
        let video_bytes: u64 = video
            .packets
            .iter()
            .map(|p| p.data.len() as u64 + CLIP_PACKET_OVERHEAD)
            .sum();
        let copies = if self.real_pipeline { 2 } else { 1 };
        ensure_clip_space(&self.output_dir, required_clip_bytes(video_bytes, copies))?;
        write_clip_file(clip_path, &video.packets, video.codec_config())?;
        if !self.real_pipeline {
            return Ok(clip_path.to_path_buf());
        }
        let mp4_path = clip_path.with_extension("mp4");
        if let Err(err) = self.export_mp4(&mp4_path, video) {
            remove_quiet(clip_path); // no orphaned `.clip` without an MP4
            return Err(err);
        }
        Ok(mp4_path)
    }

    fn export_mp4(&self, path: &Path, video: &ClipVideo) -> Result<(), OtomachiError> {
        let Some(stream) = &video.stream else {
            return Err(OtomachiError::Media(
                "stream resolution unknown; cannot write MP4".into(),
            ));
        };
        let (mp4_video, audio) = self.av_window(&video.packets);
        // Video-only clip when audio is absent or produced no frames in the window.
        let track = self.audio_config.as_ref().filter(|_| !audio.is_empty());
        if track.is_none() && self.audio_config.is_some() {
            warn!("no audio frames in the clip window; writing a video-only MP4");
        }
        let (width, height) = stream.resolution;
        write_mp4_file(
            path,
            width,
            height,
            stream.codec,
            video.codec_config(),
            mp4_video,
            track.map(|config| (config, audio.as_slice())),
        )
    }

    /// Best effort: a missing thumbnail never fails the save (the UI shows a glyph).
    fn write_thumbnail(&self, media_path: &Path) {
        if let Some(thumb) = &self.last_thumbnail
            && let Err(e) = crate::thumbnail::write_thumbnail(
                &crate::thumbnail::thumbnail_path(media_path),
                thumb,
            )
        {
            warn!("cannot write the clip thumbnail: {e}");
        }
    }

    /// Adds the clip to the library; removes its files if that fails.
    async fn register_clip(
        &mut self,
        created_ns: u64,
        media_path: &Path,
        video: &ClipVideo,
    ) -> Result<(), OtomachiError> {
        let packets = &video.packets;
        let resolution = video.stream.as_ref().map_or_else(
            || self.config.encoding_resolution.clone(),
            |s| format!("{}x{}", s.resolution.0, s.resolution.1),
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
        let clip = metadata.id.clone();
        if let Err(err) = self.storage.save_clip(metadata).await {
            remove_quiet(&media_path.with_extension("clip"));
            remove_quiet(media_path);
            remove_quiet(&crate::thumbnail::thumbnail_path(media_path));
            return Err(err);
        }
        info!(
            %clip,
            packets = packets.len(),
            path = %media_path.display(),
            "replay saved"
        );
        Ok(())
    }
}
