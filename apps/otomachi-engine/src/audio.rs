//! Audio for the replay pipeline (ADR-012, ADR-023): WASAPI loopback and/or
//! microphone, mixed into one 48 kHz stereo track -> AAC-LC.
//!
//! The audio stream lives on the video timeline. Its origin is the first video
//! frame (`pts = 0` for both), so a clip cut at a video keyframe starts with the
//! audio of the same instant.
//!
//! - [`AudioTimeline`] (portable) decides, for every captured block, how much
//!   silence to insert and how much of the block to skip, so the encoder input is
//!   contiguous. WASAPI loopback delivers nothing while the output is silent;
//!   without this, the audio would drift away from the video.
//! - [`Mixer`] (portable) keeps one timeline per source and sums them.
//! - [`spawn_worker`] (Windows) owns the audio thread: it waits for the video
//!   origin, opens the sources, mixes, encodes AAC and sends `PipelineEvent`s tagged with the
//!   pipeline generation. If the device fails, it logs a warning and the pipeline
//!   keeps producing clips without it (a failed microphone is reported with
//!   `PipelineEvent::Warning`).

mod mixer;
#[cfg(windows)]
mod worker;

pub use mixer::{Mixer, to_stereo_48k};
#[cfg(windows)]
pub use worker::{qpc_origin_of, spawn_worker};

/// AAC-LC frame length in samples per channel.
pub const AAC_FRAME_SAMPLES: i64 = 1024;
/// Target AAC bitrate (stereo AAC-LC, bit/s).
pub const AAC_BITRATE: u32 = 160_000;
/// While the loopback is idle, silence is written up to `now - IDLE_FILL_MARGIN_NS`.
#[cfg(windows)]
const IDLE_FILL_MARGIN_NS: i64 = 50_000_000;

const NS_PER_SEC: i128 = 1_000_000_000;

/// Frames to skip and frames of silence to insert before a captured block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// Silence frames inserted before the block.
    pub silence_frames: u64,
    /// Leading frames of the block already covered by the timeline (overlap).
    pub skip_frames: u64,
}

/// Position of the audio stream on the video timeline, in frames.
///
/// A block that starts later than the timeline by more than one AAC frame gets
/// silence for the difference. A late block of at most one AAC frame is
/// accepted as is (the lag stays bounded: once it exceeds one frame, the next
/// block is re-synchronised with silence). A block that starts before the
/// timeline has its overlap skipped, so audio never runs ahead of the video.
#[derive(Debug, Clone)]
pub struct AudioTimeline {
    sample_rate: i64,
    /// Next frame index on the timeline.
    position: i64,
}

impl AudioTimeline {
    /// Timeline starting at the video origin (position 0).
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: i64::from(sample_rate.max(1)),
            position: 0,
        }
    }

    /// Next frame index on the timeline.
    #[must_use]
    pub const fn position(&self) -> i64 {
        self.position
    }

    /// Timeline position in nanoseconds from the video origin.
    #[must_use]
    pub fn position_ns(&self) -> i64 {
        frames_to_ns(self.position, self.sample_rate)
    }

    /// Decides how a block of `frames` frames starting at `pts_ns` joins the
    /// stream, and advances the timeline by the frames that are kept.
    ///
    /// The frames fed to the encoder are `silence_frames` of silence followed by
    /// `frames - skip_frames` frames of the block, starting at the position the
    /// timeline had before the call.
    pub fn place(&mut self, pts_ns: i64, frames: u64) -> Placement {
        let frames = i64::try_from(frames).unwrap_or(i64::MAX);
        let at = ns_to_frames(pts_ns, self.sample_rate);
        let mut placement = Placement {
            silence_frames: 0,
            skip_frames: 0,
        };
        if at > self.position + AAC_FRAME_SAMPLES {
            let gap = at - self.position;
            placement.silence_frames = gap.unsigned_abs();
            self.position = at;
        } else if at < self.position {
            let overlap = (self.position - at).min(frames);
            placement.skip_frames = overlap.unsigned_abs();
        }
        let kept = frames - i64::try_from(placement.skip_frames).unwrap_or(i64::MAX);
        self.position += kept;
        placement
    }
}

/// Nanoseconds to frames at `sample_rate`, rounded half up (also for negative times).
fn ns_to_frames(ns: i64, sample_rate: i64) -> i64 {
    let scaled = i128::from(ns) * i128::from(sample_rate);
    let rounded = (scaled + NS_PER_SEC / 2).div_euclid(NS_PER_SEC);
    i64::try_from(rounded).unwrap_or(i64::MAX)
}

/// Frames to nanoseconds at `sample_rate`.
fn frames_to_ns(frames: i64, sample_rate: i64) -> i64 {
    let ns = i128::from(frames) * NS_PER_SEC / i128::from(sample_rate);
    i64::try_from(ns).unwrap_or(i64::MAX)
}

/// Which sources the audio thread captures (ADR-023).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioOptions {
    /// System audio (WASAPI loopback of the default render endpoint).
    pub system: bool,
    /// Microphone.
    pub mic: bool,
    /// Capture endpoint id of the microphone; `None` = default capture device.
    pub mic_device_id: Option<String>,
}

/// Sample rate of the mixed track (the encoder always gets this).
pub const MIX_SAMPLE_RATE: u32 = 48_000;
/// Channel count of the mixed track.
pub const MIX_CHANNELS: u16 = 2;

#[cfg(test)]
mod tests;
