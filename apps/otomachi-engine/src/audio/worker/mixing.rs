//! The mixing loop of the audio thread: sources to one AAC track.

use std::time::Duration;

use otomachi_encoder_win::AacEncoder;
use tracing::warn;

use super::{Controls, EventSender, LiveSource, Mixer};
use crate::pipeline::PipelineEvent;

/// Why the loop ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ending {
    /// Stopped, every source ended or encoding failed: flush what is left.
    Flush,
    ReceiverGone,
}

pub(super) struct MixLoop {
    sources: Vec<LiveSource>,
    mixer: Mixer,
    origin_ns: i64,
    was_paused: bool,
}

impl MixLoop {
    pub(super) fn new(sources: Vec<LiveSource>, origin_ns: i64) -> Self {
        Self {
            mixer: Mixer::new(sources.len()),
            sources,
            origin_ns,
            was_paused: false,
        }
    }

    pub(super) fn run(
        &mut self,
        controls: &Controls,
        encoder: &mut AacEncoder,
        send: &mut EventSender,
    ) -> Ending {
        while !controls.stopped() {
            if controls.paused() {
                self.pause();
                continue;
            }
            if self.was_paused && !self.resume(controls) {
                continue;
            }
            let got_data = self.collect(send);
            if self.sources.iter().all(|s| !s.alive) {
                break;
            }
            if let Some(ending) = self.encode_ready(controls, encoder, send) {
                return ending;
            }
            if !got_data {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        Ending::Flush
    }

    fn discard_chunks(&self) {
        self.sources.iter().for_each(LiveSource::discard_chunks);
    }

    fn pause(&mut self) {
        if !self.was_paused {
            self.was_paused = true;
            self.mixer.reset();
        }
        self.discard_chunks();
        std::thread::sleep(Duration::from_millis(50));
    }

    /// After a pause the video loop sets a new origin; waits for it. False if
    /// stopped or paused again first.
    fn resume(&mut self, controls: &Controls) -> bool {
        self.was_paused = false;
        self.discard_chunks();
        self.mixer.reset();
        while !controls.stopped() && !controls.paused() {
            if let Some(origin) = controls.origin() {
                self.origin_ns = origin;
                self.sources.iter_mut().for_each(LiveSource::touch);
                return true;
            }
            self.discard_chunks();
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// Moves waiting chunks into the mixer. Returns whether any arrived.
    fn collect(&mut self, send: &mut EventSender) -> bool {
        let mut got_data = false;
        for (track, source) in self.sources.iter_mut().enumerate() {
            got_data |= source.feed(track, self.origin_ns, &mut self.mixer, send);
        }
        got_data
    }

    /// Encodes every block the mixer has complete.
    fn encode_ready(
        &mut self,
        controls: &Controls,
        encoder: &mut AacEncoder,
        send: &mut EventSender,
    ) -> Option<Ending> {
        while !controls.stopped()
            && !controls.paused()
            && let Some((pcm, block_start_ns)) = self.mixer.pop_ready()
        {
            let packets = match encoder.encode(&pcm, block_start_ns) {
                Ok(packets) => packets,
                Err(e) => {
                    warn!("AAC encoding failed; audio stops for this clip generation: {e}");
                    return Some(Ending::Flush);
                }
            };
            let delivered = packets
                .into_iter()
                .all(|packet| send(PipelineEvent::Audio(packet)));
            if !delivered {
                return Some(Ending::ReceiverGone);
            }
        }
        None
    }

    pub(super) fn stop_sources(&mut self) {
        self.sources.iter_mut().for_each(LiveSource::stop);
    }
}
