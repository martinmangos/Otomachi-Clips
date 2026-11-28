//! The buffered window: stream changes and what a clip contains.

use super::*;

impl EngineService {
    /// Drops every buffered packet, retired ones included.
    pub(super) fn clear_replay(&mut self) {
        self.replay.clear();
        self.audio_replay.clear();
        self.retired = None;
    }

    /// Longest window a save can ask for.
    pub(super) fn longest_window(&self) -> Duration {
        Duration::from_secs(u64::from(self.config.replay_duration_seconds))
    }

    /// Adopts `next` as the current stream. Packets it cannot describe are
    /// retired with their own description (ADR-031 §6); audio is on the video
    /// timeline and stays.
    pub(super) fn switch_stream(&mut self, next: StreamDescription) {
        let previous = self.stream.replace(next);
        let Some(previous) = previous else { return };
        if Some(&previous) == self.stream.as_ref() || self.replay.is_empty() {
            return;
        }
        let fresh = match ReplayBuffer::new(self.replay.capacity(), EvictionPolicy::Fifo) {
            Ok(fresh) => fresh,
            Err(err) => {
                warn!("cannot keep the previous replay window: {err}");
                self.replay.clear();
                return;
            }
        };
        warn!(
            from = ?previous.resolution,
            "stream description changed; the previous window stays savable"
        );
        let retired = RetiredStream {
            description: previous,
            replay: std::mem::replace(&mut self.replay, fresh),
            retired_at: Instant::now(),
        };
        let window = self.longest_window();
        self.retired = Some(keep_longer(self.retired.take(), retired, window));
    }

    /// The packets a save of `start..end` exports and their description: from
    /// the current stream, or from the retired one while that holds more video.
    pub(super) fn clip_window(
        &mut self,
        start: Timestamp,
        end: Timestamp,
    ) -> Result<(Vec<CompressedPacket>, Option<StreamDescription>), OtomachiError> {
        let window = self.longest_window();
        if self.retired.as_ref().is_some_and(|r| r.expired(window)) {
            self.retired = None;
        }
        // ADR-008: a clip must start at a keyframe.
        let export = |replay: &ReplayBuffer| -> Result<Vec<CompressedPacket>, OtomachiError> {
            if replay.is_empty() {
                return Ok(Vec::new());
            }
            replay
                .snapshot(start, end)
                .map(|e| trim_to_first_keyframe(e.packets))
                .map_err(|e| OtomachiError::Replay(e.to_string()))
        };
        let current = export(&self.replay);
        if let Some(retired) = &self.retired
            && let Ok(older) = export(&retired.replay)
            && current
                .as_ref()
                .map_or(true, |c| video_duration(&older) > video_duration(c))
            && !older.is_empty()
        {
            info!(
                seconds = video_duration(&older).as_secs_f64(),
                "saving the previous stream: it holds more of the window than the new one"
            );
            return Ok((older, Some(retired.description.clone())));
        }
        Ok((current?, self.stream.clone()))
    }

    /// Audio frames for a clip whose video is `video` (keyframe-trimmed, in pts
    /// order): the frames whose pts lies in `[first pts, last pts + duration)`.
    ///
    /// Empty when there is no audio stream or no video. The window is taken by
    /// pts, not by arrival time, so the audio is cut at exactly the video range.
    pub(super) fn audio_window(&self, video: &[CompressedPacket]) -> Vec<CompressedPacket> {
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
    pub(super) fn av_window<'a>(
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
}
