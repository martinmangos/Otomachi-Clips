//! The buffered window: stream changes and what a clip contains.

use std::borrow::Borrow;
use std::sync::Arc;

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

    /// Releases packets that no save can use, including during pauses and
    /// while a source is unavailable. Call with the same clock used by saves.
    pub(crate) fn expire_replay(&mut self, now: Timestamp) {
        let window = self.longest_window();
        let cutoff = now.saturating_sub(Timestamp::from_nanos(window.as_nanos() as u64));
        self.replay.expire_before(cutoff);
        self.audio_replay.expire_before(cutoff);
        if let Some(retired) = &mut self.retired {
            retired.replay.expire_before(cutoff);
            if retired.replay.is_empty() {
                self.retired = None;
            }
        }
    }

    /// Bytes reserved by each part of the in-memory replay window.
    pub(crate) fn replay_allocations(&self) -> (usize, usize, usize) {
        (
            self.replay.allocated_bytes(),
            self.audio_replay.allocated_bytes(),
            self.retired
                .as_ref()
                .map_or(0, |r| r.replay.allocated_bytes()),
        )
    }

    /// Logs live storage and the portion of the active save that has aged out.
    pub(crate) fn log_replay_resources(&self) {
        let (video_bytes, audio_bytes, retired_bytes) = self.replay_allocations();
        let retired = self.retired.as_ref().map(|retired| &retired.replay);
        let rings = [&self.replay, &self.audio_replay]
            .into_iter()
            .chain(retired);
        let payload = rings.clone().map(ReplayBuffer::total_bytes).sum::<usize>();
        let packets = rings.clone().map(ReplayBuffer::len).sum::<usize>();
        let retained = self.active_export.map_or(0, |export| {
            let overlap = rings
                .map(ReplayBuffer::shared_allocation_overlap)
                .sum::<usize>();
            export.packet_bytes.saturating_sub(overlap) + export.index_bytes
        });
        tracing::info!(
            pid = std::process::id(),
            state = self.reported_state().as_str(),
            clips_saved = self.clips_saved,
            packets,
            payload,
            video_bytes,
            audio_bytes,
            retired_bytes,
            export_packets = self.active_export.map_or(0, |export| export.packets),
            export_extra_bytes = retained,
            "replay resources"
        );
    }

    /// Adopts `next` as the current stream. Packets it cannot describe are
    /// retired with their own description (ADR-031 §6); audio is on the video
    /// timeline and stays.
    pub(super) fn switch_stream(&mut self, next: StreamDescription) {
        let previous = self.stream.replace(next);
        let Some(previous) = previous else { return };
        self.expire_replay(Timestamp::now());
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
        &self,
        start: Timestamp,
        end: Timestamp,
    ) -> Result<(Vec<Arc<CompressedPacket>>, Option<&StreamDescription>), OtomachiError> {
        let current = video_window(&self.replay, start, end);
        if let Some(retired) = &self.retired
            && let Ok(older) = video_window(&retired.replay, start, end)
            && current
                .as_ref()
                .map_or(true, |c| video_duration(&older) > video_duration(c))
            && !older.is_empty()
        {
            info!(
                seconds = video_duration(&older).as_secs_f64(),
                "saving the previous stream: it holds more of the window than the new one"
            );
            return Ok((older, Some(&retired.description)));
        }
        Ok((current?, self.stream.as_ref()))
    }

    /// Audio frames for a clip whose video is `video` (keyframe-trimmed, in pts
    /// order): the frames whose pts lies in `[first pts, last pts + duration)`.
    ///
    /// Empty when there is no audio stream or no video. The window is taken by
    /// pts, not by arrival time, so the audio is cut at exactly the video range.
    pub(super) fn audio_window(
        &self,
        video: &[impl Borrow<CompressedPacket>],
    ) -> Vec<Arc<CompressedPacket>> {
        if self.audio_config.is_none() {
            return Vec::new();
        }
        let (Some(first), Some(last)) = (video.first(), video.last()) else {
            return Vec::new();
        };
        let start = first.borrow().pts;
        let end = packet_end(last.borrow());
        self.audio_replay
            .shared_packets()
            .filter(|p| p.pts >= start && p.pts < end)
            .cloned()
            .collect()
    }

    /// Video and audio of one clip, ending together. The audio path lags the
    /// video by the AAC encoder latency, so at save time the newest audio ends
    /// tens of ms before the newest video: the video tail past the last audio
    /// frame is dropped (to half a video frame) instead of leaving the audio
    /// short. Without audio the video is returned whole.
    pub(super) fn av_window<'a, P: Borrow<CompressedPacket>>(
        &self,
        video: &'a [P],
    ) -> (&'a [P], Vec<Arc<CompressedPacket>>) {
        let mut audio = self.audio_window(video);
        let Some(last) = audio.last() else {
            return (video, audio);
        };
        let nanos = |d: Duration| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX);
        let audio_end = packet_end(last);
        let keep = video
            .iter()
            .map(Borrow::borrow)
            .take_while(|p| p.pts.saturating_add(nanos(p.duration) / 2) <= audio_end)
            .count()
            .max(1);
        let video = &video[..keep];
        let end = packet_end(video[keep - 1].borrow());
        audio.retain(|frame| frame.pts < end);
        (video, audio)
    }
}

fn video_window(
    replay: &ReplayBuffer,
    start: Timestamp,
    end: Timestamp,
) -> Result<Vec<Arc<CompressedPacket>>, OtomachiError> {
    if replay.is_empty() {
        return Ok(Vec::new());
    }
    // ADR-008: a clip must start at a keyframe.
    replay
        .shared_packets_in(start, end)
        .map(|packets| packets.skip_while(|p| !p.is_keyframe).cloned().collect())
        .map_err(|e| OtomachiError::Replay(e.to_string()))
}

fn packet_end(packet: &CompressedPacket) -> i64 {
    let duration = i64::try_from(packet.duration.as_nanos()).unwrap_or(i64::MAX);
    packet.pts.saturating_add(duration)
}
