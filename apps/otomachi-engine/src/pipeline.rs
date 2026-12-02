//! Real capture → encode pipeline (M1 + M2).
//!
//! `WgcCapture` → even-size crop → `MfVideoEncoder` → [`PipelineEvent`]s sent to
//! the [`EngineService`](crate::service::EngineService).
//!
//! # Threading and lifecycle
//!
//! The pipeline runs on **one dedicated `std::thread`** (it owns its own
//! current-thread tokio runtime to drive the async `Capture` trait), so it never
//! blocks the main tokio runtime. The thread is started once at engine launch
//! and keeps running while the process lives: `StartReplay`/`StopCapture` only
//! gate whether the service *stores* packets (`is_recording()`). This is the
//! simplest correct option; the cost is that capture+encode keep using
//! CPU/GPU while the engine is in `Ready`. Stopping/joining happens in
//! [`PipelineHandle::stop`] (called on shutdown and on drop).
//!
//! # Pacing and back-pressure
//!
//! * [`FramePacer`] limits the rate to the configured fps (surplus frames are
//!   dropped) and never emits bursts after a stall.
//! * If the source is idle (WGC only delivers frames when the screen changes)
//!   the last frame is re-encoded so the stream stays constant-frame-rate and
//!   keyframes keep arriving every GOP.
//! * Packets go through a bounded channel; if the consumer is slow the thread
//!   waits, and the WGC frame pool drops frames instead of accumulating them.
//! * Resolution change → the encoder is drained and recreated and a new
//!   [`PipelineEvent::Stream`] is sent (the service clears its buffer).
//! * Fatal errors are reported as [`PipelineEvent::Fatal`] (no panics).

use otomachi_common::CaptureSource;
use otomachi_encoder::{EncodedAudioPacket, EncodedPacket};

mod geometry;
mod pacing;
mod runner;
mod source;
mod stage_metrics;
mod stats;

pub use geometry::{crop_bgra_to_even, encoded_size, fit_size};
pub use pacing::{
    CfrClock, FramePacer, MAX_BACKFILL, can_backfill, repeat_slack_ns, repeat_timeout,
    typical_encode,
};
pub use runner::{CaptureRunner, forward_events, spawn_recovery};
pub use source::{
    AUTO_STABLE_CHECKS, DynamicSource, auto_should_switch, followed_target, parse_dynamic_source,
    parse_source, set_followed,
};
pub use stage_metrics::{Pacing, Stage, StageMetrics};
#[cfg(test)]
use stats::stats_rates;
pub use stats::{PipelineStats, StatsSnapshot};
#[cfg(windows)]
use stats::{STATS_LOG_INTERVAL, log_stats};

/// Description of the AAC stream that follows (ADR-012).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioStreamInfo {
    pub sample_rate: u32,
    pub channels: u16,
    /// AudioSpecificConfig of the AAC-LC stream.
    pub audio_specific_config: Vec<u8>,
    /// Target average bitrate in bit/s.
    pub average_bitrate: u32,
}

/// Description of the encoded stream that follows.
#[derive(Debug, Clone)]
pub struct StreamInfo {
    pub width: u32,
    pub height: u32,
    /// Codec of the packets (ADR-021); decides the MP4 sample entry.
    pub codec: otomachi_common::Codec,
    /// Codec config (H.264 SPS/PPS, HEVC VPS/SPS/PPS in Annex-B, or the AV1
    /// sequence header OBU) if the encoder exposes it.
    pub codec_config: Option<Vec<u8>>,
    /// Encoder backend name (e.g. "H264 Encoder MFT").
    pub backend: String,
    /// True when `backend` is a hardware MFT; false means the CPU encoder.
    pub hardware: bool,
}

/// What the dashboard shows when the encoder cannot keep up (ADR-031 §7). In
/// everyday words: the encoder's name is in the log, not on screen.
fn slow_encoder_message(codec: otomachi_common::Codec, fps: u32, measured: f64) -> String {
    let advice = if codec == otomachi_common::Codec::H264 {
        "Baja la calidad en Ajustes."
    } else {
        "Cambia el formato de video a H.264 o baja la calidad en Ajustes."
    };
    format!(
        "Tu equipo graba a {measured:.0} de {fps} FPS con esta configuración y los clips se verán con saltos. {advice}"
    )
}

/// Messages from the pipeline thread to the engine.
#[derive(Debug)]
pub enum PipelineEvent {
    /// A (new) encoded stream starts. Sent before its first packet.
    Stream(StreamInfo),
    /// One encoded access unit.
    Packet(EncodedPacket),
    /// The AAC stream starts. Sent once per pipeline, before its first `Audio`.
    AudioStream(AudioStreamInfo),
    /// One AAC frame. `pts_ns` is on the video timeline (origin = first frame).
    Audio(EncodedAudioPacket),
    /// A small copy of a recent frame, for the clip's library thumbnail.
    /// Sent about every 2 s, never per frame.
    Thumbnail(crate::thumbnail::Thumbnail),
    /// Non-fatal problem (e.g. the microphone could not be opened). The pipeline
    /// keeps running; the service only shows it in the status.
    Warning(String),
    /// Unrecoverable error; the pipeline thread exits afterwards.
    Fatal(String),
}

/// Pipeline parameters.
#[derive(Debug, Clone)]
pub struct PipelineConfig {
    pub source: CaptureSource,
    pub fps: u32,
    pub bitrate_kbps: u32,
    /// Capture system audio (WASAPI loopback) next to the video.
    pub audio: bool,
    /// Capture the microphone and mix it into the audio track (ADR-023).
    pub mic_enabled: bool,
    /// Microphone endpoint id; `None` = default capture device.
    pub mic_device_id: Option<String>,
    /// Output resolution cap (ADR-023).
    pub output_resolution: otomachi_common::OutputResolution,
    /// Accept the CPU H.264 encoder when no hardware encoder works.
    pub allow_software_encoder: bool,
    /// Video codec (ADR-021). Only H.264 has a CPU fallback.
    pub codec: otomachi_common::Codec,
    /// What the capability probe advises for `codec` (ADR-033).
    pub routes: crate::capabilities::RoutePlan,
    /// The GPU that captures, converts and encodes; `None`: the process's
    /// default one (ADR-054).
    pub adapter: Option<otomachi_common::AdapterId>,
}

/// A [`PipelineEvent`] tagged with the generation of the pipeline that produced
/// it. Each restart bumps the generation, so events still queued from a
/// replaced pipeline can be recognised and dropped.
pub type TaggedEvent = (u64, PipelineEvent);

#[cfg(windows)]
pub use win::{
    PipelineHandle, PipelineRunner, peek_source, real_sources, resolve_source, spawn_pipeline,
    watch_followed_source,
};

#[cfg(windows)]
mod win;

#[cfg(test)]
mod tests;
