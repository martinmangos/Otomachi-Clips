//! Applying what the pipeline reports.

use super::*;

impl EngineService {
    /// Forgets the state of the previous encoded stream and drops its packets.
    pub(super) fn reset_stream(&mut self) {
        self.clear_replay();
        self.stream = None;
        self.audio_config = None;
        self.encoder = None;
        self.last_error = None;
        self.last_warning = None;
        // A picture of the previous source must not pass as the new one.
        self.last_thumbnail = None;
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
                info!(
                    width = info.width,
                    height = info.height,
                    backend = %info.backend,
                    hardware = info.hardware,
                    codec_config_bytes = info.codec_config.as_ref().map_or(0, Vec::len),
                    "encoded stream started"
                );
                self.switch_stream(StreamDescription {
                    codec: info.codec,
                    resolution: (info.width, info.height),
                    codec_config: info.codec_config,
                });
                self.encoder = Some((info.backend, info.hardware));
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
                let usage = if self.replay.capacity() == 0 {
                    0.0
                } else {
                    (self.replay.len() as f64 / self.replay.capacity() as f64) * 100.0
                };
                self.config.performance_governor.update(usage);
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
}
