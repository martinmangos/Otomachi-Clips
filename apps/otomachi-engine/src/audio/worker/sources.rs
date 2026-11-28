//! The open audio captures and reading their chunks.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use otomachi_audio::{AudioCapture, AudioChunk, AudioSource};
use tracing::{info, warn};

use super::{AudioOptions, EventSender, Mixer, to_stereo_48k};
use crate::audio::IDLE_FILL_MARGIN_NS;
use crate::pipeline::PipelineEvent;

/// An open capture and the channel of its chunks.
pub(super) struct LiveSource {
    name: &'static str,
    capture: AudioCapture,
    chunks: Receiver<AudioChunk>,
    last_chunk: Instant,
    pub(super) alive: bool,
}

impl LiveSource {
    fn open(name: &'static str, source: AudioSource) -> Result<Self, String> {
        match AudioCapture::start(source) {
            Ok((capture, chunks)) => {
                let f = capture.format();
                info!(
                    source = name,
                    sample_rate = f.sample_rate,
                    channels = f.channels,
                    "audio source started"
                );
                Ok(Self {
                    name,
                    capture,
                    chunks,
                    last_chunk: Instant::now(),
                    alive: true,
                })
            }
            Err(e) => {
                warn!("{name} audio unavailable: {e}");
                Err(e.to_string())
            }
        }
    }

    /// Discards everything captured so far.
    pub(super) fn discard_chunks(&self) {
        while self.chunks.try_recv().is_ok() {}
    }

    /// Forgets the idle time (after a pause).
    pub(super) fn touch(&mut self) {
        self.last_chunk = Instant::now();
    }

    /// Pushes every waiting chunk onto track `track` of `mixer`. Returns
    /// whether any arrived.
    pub(super) fn feed(
        &mut self,
        track: usize,
        origin_ns: i64,
        mixer: &mut Mixer,
        send: &mut EventSender,
    ) -> bool {
        let mut got_data = false;
        while self.alive {
            match self.chunks.try_recv() {
                Ok(chunk) => {
                    got_data = true;
                    self.touch();
                    let stereo = to_stereo_48k(
                        &chunk.samples,
                        usize::from(chunk.channels),
                        chunk.sample_rate,
                    );
                    mixer.push(track, chunk.pts_ns - origin_ns, &stereo);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => self.retire(track, mixer, send),
            }
        }
        self.fill_idle(track, origin_ns, mixer);
        got_data
    }

    fn retire(&mut self, track: usize, mixer: &mut Mixer, send: &mut EventSender) {
        warn!("{} audio ended; continuing without it", self.name);
        self.alive = false;
        mixer.retire(track);
        if self.name == "microphone" {
            let _ = send(PipelineEvent::Warning(
                "El micrófono se desconectó; los clips ya no incluyen tu voz".to_owned(),
            ));
        }
    }

    /// Idle source (loopback while nothing plays, or a mic glitch): keeps its
    /// timeline near the present with silence so it does not hold back the
    /// others. The margin leaves room for a late chunk of the last moments.
    fn fill_idle(&self, track: usize, origin_ns: i64, mixer: &mut Mixer) {
        if self.alive && self.last_chunk.elapsed() >= Duration::from_millis(50) {
            let now = otomachi_audio::qpc_now_ns() - origin_ns - IDLE_FILL_MARGIN_NS;
            mixer.idle(track, now);
        }
    }

    pub(super) fn stop(&mut self) {
        if let Err(e) = self.capture.stop() {
            warn!("{} audio capture ended with error: {e}", self.name);
        }
    }
}

/// The sources the options ask for that could be opened. A microphone that
/// fails is also reported to the dashboard.
pub(super) fn open_sources(options: &AudioOptions, send: &mut EventSender) -> Vec<LiveSource> {
    let mut sources = Vec::new();
    if options.system {
        sources.extend(LiveSource::open("system", AudioSource::SystemLoopback).ok());
    }
    if !options.mic {
        return sources;
    }
    let device = options
        .mic_device_id
        .clone()
        .map_or(AudioSource::Microphone, AudioSource::Device);
    match LiveSource::open("microphone", device) {
        Ok(microphone) => sources.push(microphone),
        Err(e) => {
            let _ = send(PipelineEvent::Warning(format!(
                "No se pudo abrir el micrófono; los clips no incluirán tu voz ({e})"
            )));
        }
    }
    sources
}
