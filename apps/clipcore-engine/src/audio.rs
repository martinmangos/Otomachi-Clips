//! System audio for the replay pipeline (ADR-012): WASAPI loopback -> AAC-LC.
//!
//! The audio stream lives on the video timeline. Its origin is the first video
//! frame (`pts = 0` for both), so a clip cut at a video keyframe starts with the
//! audio of the same instant.
//!
//! - [`AudioTimeline`] (portable) decides, for every captured block, how much
//!   silence to insert and how much of the block to skip, so the encoder input is
//!   contiguous. WASAPI loopback delivers nothing while the output is silent;
//!   without this, the audio would drift away from the video.
//! - [`spawn_worker`] (Windows) owns the audio thread: it waits for the video
//!   origin, opens loopback, encodes AAC and sends `PipelineEvent`s tagged with the
//!   pipeline generation. If the device fails, it logs a warning and the pipeline
//!   keeps producing video-only clips.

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

/// The origin on the QPC clock of the audio chunks, for a video frame captured at `frame_time`.
///
/// The frame's `Instant` is converted by subtracting its age from the current QPC time.
#[cfg(windows)]
#[must_use]
pub fn qpc_origin_of(frame_time: std::time::Instant) -> i64 {
    let age = i64::try_from(frame_time.elapsed().as_nanos()).unwrap_or(i64::MAX);
    clipcore_audio::qpc_now_ns().saturating_sub(age)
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
#[cfg(windows)]
pub fn spawn_worker(
    origin_ns: std::sync::Arc<std::sync::atomic::AtomicI64>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    paused: std::sync::Arc<std::sync::atomic::AtomicBool>,
    send: Box<dyn FnMut(crate::pipeline::PipelineEvent) -> bool + Send>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("clipcore-audio-enc".to_owned())
        .spawn(move || {
            let mut send = send;
            run_worker(&origin_ns, &stop, &paused, &mut send);
        })
}

#[cfg(windows)]
fn run_worker(
    origin: &std::sync::atomic::AtomicI64,
    stop: &std::sync::atomic::AtomicBool,
    paused: &std::sync::atomic::AtomicBool,
    send: &mut Box<dyn FnMut(crate::pipeline::PipelineEvent) -> bool + Send>,
) {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use clipcore_audio::{AudioCapture, AudioSource};
    use clipcore_encoder_win::AacEncoder;
    use tracing::{info, warn};

    use crate::pipeline::{AudioStreamInfo, PipelineEvent};

    // 1. Wait for the initial video origin.
    let mut origin_ns = loop {
        let val = origin.load(Ordering::SeqCst);
        if val != i64::MIN {
            break val;
        }
        if stop.load(Ordering::SeqCst) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    };

    // 2. Open the loopback of the default render endpoint.
    let (mut capture, chunks) = match AudioCapture::start(AudioSource::SystemLoopback) {
        Ok(started) => started,
        Err(e) => {
            warn!("system audio unavailable; clips will be video-only: {e}");
            return;
        }
    };
    let format = capture.format();
    let channels = usize::from(format.channels);

    // 3. Encoder and stream description (sent before the first packet).
    let mut encoder = match AacEncoder::new(format.sample_rate, format.channels, AAC_BITRATE) {
        Ok(encoder) => encoder,
        Err(e) => {
            warn!("AAC encoder unavailable; clips will be video-only: {e}");
            return;
        }
    };
    let info_event = PipelineEvent::AudioStream(AudioStreamInfo {
        sample_rate: format.sample_rate,
        channels: format.channels,
        audio_specific_config: encoder.audio_specific_config(),
        average_bitrate: AAC_BITRATE,
    });
    info!(
        sample_rate = format.sample_rate,
        channels = format.channels,
        encoder = encoder.backend_name(),
        float_input = encoder.uses_float_input(),
        "system audio capture started"
    );
    if !send(info_event) {
        return;
    }

    // 4. Capture -> timeline -> AAC until stopped.
    let mut timeline = AudioTimeline::new(format.sample_rate);
    let mut was_paused = false;
    while !stop.load(Ordering::SeqCst) {
        if paused.load(Ordering::SeqCst) {
            if !was_paused {
                was_paused = true;
                timeline = AudioTimeline::new(format.sample_rate);
            }
            while chunks.try_recv().is_ok() {}
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        if was_paused {
            was_paused = false;
            while chunks.try_recv().is_ok() {}
            timeline = AudioTimeline::new(format.sample_rate);
            let mut acquired = false;
            while !stop.load(Ordering::SeqCst) && !paused.load(Ordering::SeqCst) {
                let val = origin.load(Ordering::SeqCst);
                if val != i64::MIN {
                    origin_ns = val;
                    acquired = true;
                    break;
                }
                while chunks.try_recv().is_ok() {}
                std::thread::sleep(Duration::from_millis(5));
            }
            if !acquired {
                continue;
            }
        }
        // `block_start_ns` is where the fed PCM starts on the timeline; the encoder
        // continues from there, so the input stays contiguous.
        let (pcm, block_start_ns) = match chunks.recv_timeout(Duration::from_millis(50)) {
            Ok(chunk) => {
                let frames = (chunk.samples.len() / channels) as u64;
                let block_start_ns = timeline.position_ns();
                let placement = timeline.place(chunk.pts_ns - origin_ns, frames);
                let silence = usize::try_from(placement.silence_frames).unwrap_or(0) * channels;
                let skip = usize::try_from(placement.skip_frames).unwrap_or(0) * channels;
                let mut pcm = vec![0.0_f32; silence];
                pcm.extend_from_slice(&chunk.samples[skip..]);
                (pcm, block_start_ns)
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                // Idle loopback (nothing is playing): keep the timeline close to the
                // present with silence, so the track does not fall behind the video.
                // The margin leaves room for a late chunk of the last moments.
                let now_rel = clipcore_audio::qpc_now_ns() - origin_ns - IDLE_FILL_MARGIN_NS;
                let block_start_ns = timeline.position_ns();
                let placement = timeline.place(now_rel, 0);
                let silence = usize::try_from(placement.silence_frames).unwrap_or(0) * channels;
                (vec![0.0_f32; silence], block_start_ns)
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };
        if pcm.is_empty() {
            continue;
        }
        match encoder.encode(&pcm, block_start_ns) {
            Ok(packets) => {
                for packet in packets {
                    if !send(PipelineEvent::Audio(packet)) {
                        return;
                    }
                }
            }
            Err(e) => {
                warn!("AAC encoding failed; audio stops for this clip generation: {e}");
                break;
            }
        }
    }

    // 5. Flush the encoder and stop the device.
    match encoder.drain() {
        Ok(packets) => {
            for packet in packets {
                if !send(PipelineEvent::Audio(packet)) {
                    break;
                }
            }
        }
        Err(e) => warn!("AAC drain failed: {e}"),
    }
    if let Err(e) = capture.stop() {
        warn!("system audio capture ended with error: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: i64 = 48_000;

    /// Feeds `(pts_ns, frames)` blocks and returns the total silence inserted
    /// and the frames fed to the encoder.
    fn run(timeline: &mut AudioTimeline, blocks: &[(i64, u64)]) -> (u64, u64) {
        let (mut silence, mut fed) = (0u64, 0u64);
        for &(pts, frames) in blocks {
            let p = timeline.place(pts, frames);
            silence += p.silence_frames;
            fed += frames - p.skip_frames;
        }
        (silence, fed)
    }

    #[test]
    fn contiguous_blocks_need_no_silence_or_skip() {
        let mut t = AudioTimeline::new(48_000);
        let block = 480u64; // 10 ms
        for i in 0..100 {
            let pts = frames_to_ns(i * block as i64, SR);
            assert_eq!(
                t.place(pts, block),
                Placement {
                    silence_frames: 0,
                    skip_frames: 0
                }
            );
        }
        assert_eq!(t.position(), 100 * block as i64);
        assert_eq!(t.position_ns(), frames_to_ns(100 * block as i64, SR));
    }

    #[test]
    fn a_long_gap_is_filled_with_exactly_its_length_in_silence() {
        let mut t = AudioTimeline::new(48_000);
        // First block at the origin, then 500 ms of loopback silence.
        assert_eq!(t.place(0, 480).silence_frames, 0);
        let p = t.place(frames_to_ns(480 + 24_000, SR), 480);
        assert_eq!(p.silence_frames, 24_000);
        assert_eq!(p.skip_frames, 0);
        // The timeline now sits exactly on the block that arrived.
        assert_eq!(t.position(), 480 + 24_000 + 480);
    }

    #[test]
    fn a_block_before_the_origin_is_trimmed_and_the_rest_starts_at_zero() {
        let mut t = AudioTimeline::new(48_000);
        // 10 ms of audio captured before the first video frame (480 frames) is dropped...
        let p = t.place(-frames_to_ns(480, SR), 480);
        assert_eq!(p.skip_frames, 480);
        assert_eq!(t.position(), 0);
        // ...and a block that straddles the origin keeps only its part after it.
        let p = t.place(-frames_to_ns(100, SR), 480);
        assert_eq!(p.skip_frames, 100);
        assert_eq!(t.position(), 380);
    }

    #[test]
    fn a_block_starting_inside_the_timeline_is_skipped_to_resynchronise() {
        let mut t = AudioTimeline::new(48_000);
        t.place(0, 4_800); // timeline at 100 ms
        // Block claims to start at 90 ms: its first 480 frames are already covered.
        let p = t.place(frames_to_ns(4_320, SR), 480);
        assert_eq!(p.skip_frames, 480);
        assert_eq!(p.silence_frames, 0);
        assert_eq!(
            t.position(),
            4_800 + 0,
            "timeline ends where the block ends"
        );
    }

    #[test]
    fn small_lags_are_tolerated_then_resynchronised_with_bounded_error() {
        let mut t = AudioTimeline::new(48_000);
        let block = 480i64; // 10 ms per block, but each arrives 19 frames (~0.4 ms) later than the last
        let late = 19i64;
        let mut total_silence = 0u64;
        for i in 0..1_000i64 {
            // Block i really starts at i * (block + late).
            let pts = i * (block + late);
            let p = t.place(frames_to_ns(pts, SR), block as u64);
            total_silence += p.silence_frames;
            // Lag of the timeline behind the real end of the block: it grows with
            // every block and is cut back to 0 by silence once it exceeds one AAC frame.
            let lag = pts + block - t.position();
            assert!(
                (0..=AAC_FRAME_SAMPLES + late).contains(&lag),
                "lag {lag} at block {i}"
            );
        }
        // Totals: the timeline holds 1000 blocks plus all silence. Its end is
        // within one AAC frame behind the real end of the last block.
        let real_end = 999 * (block + late) + block;
        let timeline_end = 1_000 * block + total_silence as i64;
        assert!((0..=AAC_FRAME_SAMPLES + late).contains(&(real_end - timeline_end)));
        assert!(total_silence > 0);
    }

    #[test]
    fn frame_and_ns_conversions_round_trip() {
        for frames in [0i64, 1, 480, 1024, 48_000, 1_000_000] {
            assert_eq!(ns_to_frames(frames_to_ns(frames, SR), SR), frames);
        }
        assert_eq!(frames_to_ns(1024, SR), 21_333_333);
        assert_eq!(ns_to_frames(21_333_333, SR), 1024);
    }

    #[test]
    fn run_helper_totals_match_the_timeline() {
        let mut t = AudioTimeline::new(48_000);
        let (silence, fed) = run(
            &mut t,
            &[
                (0, 480),
                (frames_to_ns(480, SR) + frames_to_ns(9_600, SR), 480),
            ],
        );
        assert_eq!(silence, 9_600);
        assert_eq!(fed, 960);
        assert_eq!(t.position(), 480 + 9_600 + 480);
    }
}
