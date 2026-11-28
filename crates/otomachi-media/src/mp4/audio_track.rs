//! The optional AAC track, interleaved one chunk per video GOP.

use super::*;

impl<W: Write + Seek> Mp4Writer<W> {
    /// Adds the AAC audio track. Must be called before the first video sample.
    ///
    /// # Errors
    /// `Media` if a track was already added, video samples were already
    /// written, the sample rate is outside `1..=65535`, the channel count is
    /// 0, or the AudioSpecificConfig is empty.
    pub fn add_audio_track(&mut self, config: AudioTrackConfig) -> Result<(), OtomachiError> {
        if self.audio.is_some() {
            return Err(OtomachiError::Media("audio track already added".into()));
        }
        if !self.samples.is_empty() {
            return Err(OtomachiError::Media(
                "audio track must be added before the first video sample".into(),
            ));
        }
        if config.sample_rate == 0 || config.sample_rate > MAX_AUDIO_SAMPLE_RATE {
            return Err(OtomachiError::Media(format!(
                "invalid MP4 audio sample rate: {}",
                config.sample_rate
            )));
        }
        if config.channels == 0 {
            return Err(OtomachiError::Media(
                "audio needs at least one channel".into(),
            ));
        }
        if config.audio_specific_config.is_empty() {
            return Err(OtomachiError::Media("empty AudioSpecificConfig".into()));
        }
        self.audio = Some(AudioTrack {
            config,
            samples: Vec::new(),
            chunks: Vec::new(),
            pending: Vec::new(),
            pending_samples: Vec::new(),
            last_pts: None,
        });
        Ok(())
    }

    /// Appends one raw AAC frame to the audio track.
    ///
    /// Frames are buffered and written at the next video GOP boundary, so they
    /// must be fed in time order relative to the video (the caller merges both
    /// streams by pts).
    ///
    /// # Errors
    /// `Media` if there is no audio track, no video sample was written yet,
    /// `pts_ns` precedes the video timeline start or goes backwards, or the
    /// frame is empty.
    pub fn write_audio_sample(
        &mut self,
        frame: &[u8],
        pts_ns: i64,
        duration: Duration,
    ) -> Result<(), OtomachiError> {
        let origin = self.first_pts.ok_or_else(|| {
            OtomachiError::Media("audio sample before the first video sample".into())
        })?;
        let audio = self
            .audio
            .as_mut()
            .ok_or_else(|| OtomachiError::Media("no audio track in this MP4".into()))?;
        if frame.is_empty() {
            return Err(OtomachiError::Media("empty audio frame".into()));
        }
        if pts_ns < origin {
            return Err(OtomachiError::Media(format!(
                "audio pts {pts_ns} precedes the video start {origin}"
            )));
        }
        if let Some(last) = audio.last_pts.filter(|&last| pts_ns < last) {
            return Err(OtomachiError::Media(format!(
                "non-monotonic audio pts: {pts_ns} after {last}"
            )));
        }
        let size = u32::try_from(frame.len())
            .map_err(|_| OtomachiError::Media("audio frame too large".into()))?;
        let rate = audio.config.sample_rate;
        let dts = nanos_to_ticks_at(i128::from(pts_ns) - i128::from(origin), rate);
        let duration = nanos_to_ticks_at(
            i128::try_from(duration.as_nanos()).unwrap_or(i128::MAX),
            rate,
        )
        .max(1);

        audio.pending.extend_from_slice(frame);
        audio.pending_samples.push(SampleRecord {
            size,
            dts,
            duration,
            sync: true,
        });
        audio.last_pts = Some(pts_ns);
        Ok(())
    }

    /// Writes the buffered audio frames as one chunk. Called before each video
    /// keyframe after the first and by `finish`.
    pub(super) fn flush_audio(&mut self) -> Result<(), OtomachiError> {
        let Some(audio) = self.audio.as_mut() else {
            return Ok(());
        };
        if audio.pending_samples.is_empty() {
            return Ok(());
        }
        let bytes = std::mem::take(&mut audio.pending);
        self.out.write_all(&bytes).map_err(io_err)?;
        audio.chunks.push(ChunkRecord {
            offset: self.data_pos,
            samples: count_u32(audio.pending_samples.len()),
        });
        self.data_pos += bytes.len() as u64;
        audio.samples.append(&mut audio.pending_samples);
        Ok(())
    }
}
