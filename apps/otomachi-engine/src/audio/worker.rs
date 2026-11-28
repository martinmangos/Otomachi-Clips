//! The audio thread: sources, mixing, AAC and events.

mod mixing;
mod sources;

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use otomachi_encoder_win::AacEncoder;
use tracing::{info, warn};

use super::*;
use crate::pipeline::{AudioStreamInfo, PipelineEvent};
use mixing::{Ending, MixLoop};
use sources::{LiveSource, open_sources};

/// Delivers an event to the engine; `false` once it no longer accepts any.
type EventSender = Box<dyn FnMut(PipelineEvent) -> bool + Send>;

/// The flags the video loop controls the audio thread with.
struct Controls {
    /// QPC time of the first video frame; `i64::MIN` while there is none.
    origin_ns: std::sync::Arc<AtomicI64>,
    stop: std::sync::Arc<AtomicBool>,
    paused: std::sync::Arc<AtomicBool>,
}

impl Controls {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    fn origin(&self) -> Option<i64> {
        Some(self.origin_ns.load(Ordering::SeqCst)).filter(|&o| o != i64::MIN)
    }
}

/// The origin on the QPC clock of the audio chunks, for a video frame captured at `frame_time`.
///
/// The frame's `Instant` is converted by subtracting its age from the current QPC time.
#[must_use]
pub fn qpc_origin_of(frame_time: std::time::Instant) -> i64 {
    let age = i64::try_from(frame_time.elapsed().as_nanos()).unwrap_or(i64::MAX);
    otomachi_audio::qpc_now_ns().saturating_sub(age)
}

/// Starts the audio thread of one pipeline generation.
///
/// `origin_ns` is set by the video loop at its first frame (QPC ns). Until then
/// the thread waits, so no audio is captured before the timeline has an origin.
/// `stop` ends the thread; `send` returns `false` once the engine no longer
/// accepts events.
///
/// # Errors
/// Fails only if the OS cannot create the thread. Device and encoder failures
/// are logged and end the audio thread without affecting video.
pub fn spawn_worker(
    origin_ns: std::sync::Arc<AtomicI64>,
    stop: std::sync::Arc<AtomicBool>,
    paused: std::sync::Arc<AtomicBool>,
    options: AudioOptions,
    send: Box<dyn FnMut(PipelineEvent) -> bool + Send>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    let controls = Controls {
        origin_ns,
        stop,
        paused,
    };
    std::thread::Builder::new()
        .name("otomachi-audio-enc".to_owned())
        .spawn(move || {
            let mut send = send;
            run_worker(&controls, &options, &mut send);
        })
}

fn run_worker(controls: &Controls, options: &AudioOptions, send: &mut EventSender) {
    // 1. Wait for the initial video origin.
    let Some(origin_ns) = wait_for_origin(controls) else {
        return;
    };
    // 2. Open the sources. A failing one is skipped; the others keep going.
    let sources = open_sources(options, send);
    if sources.is_empty() {
        warn!("no audio source available; clips will be video-only");
        return;
    }
    // 3. Encoder and stream description (sent before the first packet).
    let Some(mut encoder) = start_encoder(&sources, send) else {
        return;
    };
    // 4. Capture -> per-source timeline -> mix -> AAC until stopped.
    let mut mix = MixLoop::new(sources, origin_ns);
    if mix.run(controls, &mut encoder, send) == Ending::ReceiverGone {
        return;
    }
    // 5. Flush the encoder and stop the devices.
    flush(&mut encoder, send);
    mix.stop_sources();
}

fn wait_for_origin(controls: &Controls) -> Option<i64> {
    loop {
        if let Some(origin) = controls.origin() {
            return Some(origin);
        }
        if controls.stopped() {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn start_encoder(sources: &[LiveSource], send: &mut EventSender) -> Option<AacEncoder> {
    let encoder = match AacEncoder::new(MIX_SAMPLE_RATE, MIX_CHANNELS, AAC_BITRATE) {
        Ok(encoder) => encoder,
        Err(e) => {
            warn!("AAC encoder unavailable; clips will be video-only: {e}");
            return None;
        }
    };
    let description = PipelineEvent::AudioStream(AudioStreamInfo {
        sample_rate: MIX_SAMPLE_RATE,
        channels: MIX_CHANNELS,
        audio_specific_config: encoder.audio_specific_config(),
        average_bitrate: AAC_BITRATE,
    });
    info!(
        sources = sources.len(),
        encoder = encoder.backend_name(),
        float_input = encoder.uses_float_input(),
        "audio capture started"
    );
    send(description).then_some(encoder)
}

fn flush(encoder: &mut AacEncoder, send: &mut EventSender) {
    match encoder.drain() {
        Ok(packets) => {
            // A gone receiver needs no handling while flushing.
            let _ = packets
                .into_iter()
                .all(|packet| send(PipelineEvent::Audio(packet)));
        }
        Err(e) => warn!("AAC drain failed: {e}"),
    }
}
