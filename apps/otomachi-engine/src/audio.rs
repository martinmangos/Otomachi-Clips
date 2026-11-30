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

/// Converts interleaved `channels`-channel `rate` Hz samples to interleaved
/// stereo at [`MIX_SAMPLE_RATE`].
///
/// Mono is duplicated to both channels; with more than two channels only the
/// first two (front left/right) are kept. Resampling is linear interpolation
/// per block.
///
/// shortcut: stateless per block (a sub-sample step at block edges, no low-pass
/// before decimation). WASAPI already delivers 48 kHz stereo through
/// `AUTOCONVERTPCM`, so this only runs for devices that reject that request;
/// upgrade to a stateful polyphase resampler if such devices matter.
#[must_use]
pub fn to_stereo_48k(samples: &[f32], channels: usize, rate: u32) -> Vec<f32> {
    let ch = channels.max(1);
    let frames = samples.len() / ch;
    let frame = |f: usize| (samples[f * ch], samples[f * ch + 1.min(ch - 1)]);
    if rate == MIX_SAMPLE_RATE || rate == 0 {
        let mut out = Vec::with_capacity(frames * 2);
        for f in 0..frames {
            let (l, r) = frame(f);
            out.extend_from_slice(&[l, r]);
        }
        return out;
    }
    let out_frames =
        (frames as u64 * u64::from(MIX_SAMPLE_RATE) + u64::from(rate) / 2) / u64::from(rate);
    let mut out = Vec::with_capacity(out_frames as usize * 2);
    for i in 0..out_frames {
        let pos = i as f64 * f64::from(rate) / f64::from(MIX_SAMPLE_RATE);
        let i0 = (pos as usize).min(frames.saturating_sub(1));
        let i1 = (i0 + 1).min(frames.saturating_sub(1));
        let t = (pos - i0 as f64) as f32;
        let ((l0, r0), (l1, r1)) = (frame(i0), frame(i1));
        out.push(l0 + (l1 - l0) * t);
        out.push(r0 + (r1 - r0) * t);
    }
    out
}

/// One source on the mix: its own placement on the video timeline plus the
/// stereo frames it has produced that are not mixed out yet.
#[derive(Debug)]
struct Track {
    timeline: AudioTimeline,
    /// Interleaved stereo, starting at the mixer's `out_frames`.
    queue: std::collections::VecDeque<f32>,
    /// A retired track (device lost) no longer holds the output back.
    live: bool,
}

/// Sums several sources into one stereo 48 kHz stream on the video timeline.
///
/// Every source is placed with its own [`AudioTimeline`] (QPC pts, silence for
/// gaps), so all of them stay aligned with the video. Output is released up to
/// the shortest live track; a source with no data is kept moving with
/// [`Mixer::idle`], i.e. it counts as silence.
///
/// shortcut: no clock-drift correction between devices; each block is re-placed
/// by its own QPC pts, so drift shows up as occasional skipped/silent frames
/// (bounded by one AAC frame), not as a growing offset.
#[derive(Debug)]
pub struct Mixer {
    tracks: Vec<Track>,
    /// Frames already handed out.
    out_frames: i64,
}

impl Mixer {
    /// A mixer for `sources` sources, all starting at the video origin.
    #[must_use]
    pub fn new(sources: usize) -> Self {
        let mut tracks = Vec::new();
        tracks.resize_with(sources, || Track {
            timeline: AudioTimeline::new(MIX_SAMPLE_RATE),
            queue: std::collections::VecDeque::new(),
            live: true,
        });
        Self {
            tracks,
            out_frames: 0,
        }
    }

    /// Back to the video origin (after a pause); retired sources stay retired.
    pub fn reset(&mut self) {
        self.out_frames = 0;
        for t in &mut self.tracks {
            t.timeline = AudioTimeline::new(MIX_SAMPLE_RATE);
            t.queue.clear();
        }
    }

    /// Adds a stereo block of `source` whose first frame is at `pts_ns` from the origin.
    pub fn push(&mut self, source: usize, pts_ns: i64, stereo: &[f32]) {
        let frames = (stereo.len() / 2) as u64;
        let track = &mut self.tracks[source];
        let placement = track.timeline.place(pts_ns, frames);
        let silence = usize::try_from(placement.silence_frames).unwrap_or(0) * 2;
        let skip = usize::try_from(placement.skip_frames).unwrap_or(0) * 2;
        track.queue.extend(std::iter::repeat_n(0.0, silence));
        track.queue.extend(&stereo[skip.min(stereo.len())..]);
    }

    /// `source` produced nothing: moves it up to `now_rel_ns` with silence.
    pub fn idle(&mut self, source: usize, now_rel_ns: i64) {
        self.push(source, now_rel_ns, &[]);
    }

    /// `source` is gone: it stops limiting the output.
    pub fn retire(&mut self, source: usize) {
        self.tracks[source].live = false;
    }

    /// Mixed frames every live source has covered, with the start of the block
    /// in ns from the origin. `None` when nothing is ready.
    pub fn pop_ready(&mut self) -> Option<(Vec<f32>, i64)> {
        let ready = self
            .tracks
            .iter()
            .filter(|t| t.live)
            .map(|t| t.queue.len() / 2)
            .min()?;
        if ready == 0 {
            return None;
        }
        let mut out = vec![0.0_f32; ready * 2];
        for t in &mut self.tracks {
            let take = (ready * 2).min(t.queue.len());
            for (o, s) in out.iter_mut().zip(t.queue.drain(..take)) {
                *o += s;
            }
        }
        for o in &mut out {
            *o = o.clamp(-1.0, 1.0);
        }
        let start = frames_to_ns(self.out_frames, i64::from(MIX_SAMPLE_RATE));
        self.out_frames += ready as i64;
        Some((out, start))
    }
}

/// The origin on the QPC clock of the audio chunks, for a video frame captured at `frame_time`.
///
/// The frame's `Instant` is converted by subtracting its age from the current QPC time.
#[cfg(windows)]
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
#[cfg(windows)]
pub fn spawn_worker(
    origin_ns: std::sync::Arc<std::sync::atomic::AtomicI64>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    paused: std::sync::Arc<std::sync::atomic::AtomicBool>,
    options: AudioOptions,
    send: Box<dyn FnMut(crate::pipeline::PipelineEvent) -> bool + Send>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("otomachi-audio-enc".to_owned())
        .spawn(move || {
            let _priority = otomachi_audio::AudioThreadPriority::acquire();
            let mut send = send;
            run_worker(&origin_ns, &stop, &paused, &options, &mut send);
        })
}

/// An open capture and the channel of its chunks.
#[cfg(windows)]
struct LiveSource {
    name: &'static str,
    capture: otomachi_audio::AudioCapture,
    chunks: std::sync::mpsc::Receiver<otomachi_audio::AudioChunk>,
    last_chunk: std::time::Instant,
    alive: bool,
}

#[cfg(windows)]
fn run_worker(
    origin: &std::sync::atomic::AtomicI64,
    stop: &std::sync::atomic::AtomicBool,
    paused: &std::sync::atomic::AtomicBool,
    options: &AudioOptions,
    send: &mut Box<dyn FnMut(crate::pipeline::PipelineEvent) -> bool + Send>,
) {
    use std::sync::atomic::Ordering;
    use std::sync::mpsc::TryRecvError;
    use std::time::{Duration, Instant};

    use otomachi_audio::{AudioCapture, AudioSource};
    use otomachi_encoder_win::AacEncoder;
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

    // 2. Open the sources. A failing one is skipped; the others keep going.
    let mut sources: Vec<LiveSource> = Vec::new();
    let mut open = |name: &'static str, source: AudioSource| match AudioCapture::start(source) {
        Ok((capture, chunks)) => {
            let f = capture.format();
            info!(
                source = name,
                sample_rate = f.sample_rate,
                channels = f.channels,
                "audio source started"
            );
            sources.push(LiveSource {
                name,
                capture,
                chunks,
                last_chunk: Instant::now(),
                alive: true,
            });
            None
        }
        Err(e) => {
            warn!("{name} audio unavailable: {e}");
            Some(e)
        }
    };
    if options.system {
        open("system", AudioSource::SystemLoopback);
    }
    if options.mic {
        let source = options
            .mic_device_id
            .clone()
            .map_or(AudioSource::Microphone, AudioSource::Device);
        if let Some(e) = open("microphone", source) {
            let _ = send(PipelineEvent::Warning(format!(
                "No se pudo abrir el micrófono; los clips no incluirán tu voz ({e})"
            )));
        }
    }
    if sources.is_empty() {
        warn!("no audio source available; clips will be video-only");
        return;
    }

    // 3. Encoder and stream description (sent before the first packet).
    let mut encoder = match AacEncoder::new(MIX_SAMPLE_RATE, MIX_CHANNELS, AAC_BITRATE) {
        Ok(encoder) => encoder,
        Err(e) => {
            warn!("AAC encoder unavailable; clips will be video-only: {e}");
            return;
        }
    };
    let info_event = PipelineEvent::AudioStream(AudioStreamInfo {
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
    if !send(info_event) {
        return;
    }

    // 4. Capture -> per-source timeline -> mix -> AAC until stopped.
    let mut mixer = Mixer::new(sources.len());
    let mut was_paused = false;
    let drain = |sources: &[LiveSource]| {
        for s in sources {
            while s.chunks.try_recv().is_ok() {}
        }
    };
    'run: while !stop.load(Ordering::SeqCst) {
        if paused.load(Ordering::SeqCst) {
            if !was_paused {
                was_paused = true;
                mixer.reset();
            }
            drain(&sources);
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        if was_paused {
            was_paused = false;
            drain(&sources);
            mixer.reset();
            let mut acquired = false;
            while !stop.load(Ordering::SeqCst) && !paused.load(Ordering::SeqCst) {
                let val = origin.load(Ordering::SeqCst);
                if val != i64::MIN {
                    origin_ns = val;
                    acquired = true;
                    break;
                }
                drain(&sources);
                std::thread::sleep(Duration::from_millis(5));
            }
            if !acquired {
                continue;
            }
            for s in &mut sources {
                s.last_chunk = Instant::now();
            }
        }

        let mut got_data = false;
        for (i, s) in sources.iter_mut().enumerate() {
            while s.alive {
                match s.chunks.try_recv() {
                    Ok(chunk) => {
                        got_data = true;
                        s.last_chunk = Instant::now();
                        let stereo = to_stereo_48k(
                            &chunk.samples,
                            usize::from(chunk.channels),
                            chunk.sample_rate,
                        );
                        mixer.push(i, chunk.pts_ns - origin_ns, &stereo);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        warn!("{} audio ended; continuing without it", s.name);
                        s.alive = false;
                        mixer.retire(i);
                        if s.name == "microphone" {
                            let _ = send(PipelineEvent::Warning(
                                "El micrófono se desconectó; los clips ya no incluyen tu voz"
                                    .to_owned(),
                            ));
                        }
                    }
                }
            }
            // Idle source (loopback while nothing plays, or a mic glitch): keep its
            // timeline near the present with silence so it does not hold back the
            // others. The margin leaves room for a late chunk of the last moments.
            if s.alive && s.last_chunk.elapsed() >= Duration::from_millis(50) {
                let now_rel = otomachi_audio::qpc_now_ns() - origin_ns - IDLE_FILL_MARGIN_NS;
                mixer.idle(i, now_rel);
            }
        }
        if sources.iter().all(|s| !s.alive) {
            break;
        }
        while let Some((pcm, block_start_ns)) = mixer.pop_ready() {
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
                    break 'run;
                }
            }
        }
        if !got_data {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    // 5. Flush the encoder and stop the devices.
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
    for s in &mut sources {
        if let Err(e) = s.capture.stop() {
            warn!("{} audio capture ended with error: {e}", s.name);
        }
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
        assert_eq!(t.position(), 4_800, "timeline ends where the block ends");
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

    fn mono(v: f32, n: usize) -> Vec<f32> {
        to_stereo_48k(&vec![v; n], 1, 48_000)
    }

    #[test]
    fn mono_is_duplicated_and_extra_channels_are_dropped() {
        assert_eq!(to_stereo_48k(&[0.1, 0.2], 1, 48_000), [0.1, 0.1, 0.2, 0.2]);
        assert_eq!(to_stereo_48k(&[0.1, 0.2], 2, 48_000), [0.1, 0.2]);
        assert_eq!(
            to_stereo_48k(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0], 3, 48_000),
            [1.0, 2.0, 4.0, 5.0]
        );
    }

    #[test]
    fn resampling_scales_the_length_and_interpolates() {
        let ramp: Vec<f32> = (0..100).map(|i| i as f32).collect();
        let up = to_stereo_48k(&ramp, 1, 24_000);
        assert_eq!(up.len(), 400); // 100 -> 200 frames, stereo
        assert_eq!(up[2], 0.5, "midpoint between samples 0 and 1");
        assert!(up.chunks(2).all(|f| f[0] == f[1]));
        let down = to_stereo_48k(&ramp, 1, 96_000);
        assert_eq!(down.len(), 100); // 50 frames
        assert_eq!(down[2], 2.0);
        assert!(to_stereo_48k(&[], 2, 44_100).is_empty());
    }

    #[test]
    fn mixer_sums_sources_and_clamps() {
        let mut m = Mixer::new(2);
        m.push(0, 0, &[0.8, -0.9, 0.1, 0.1]);
        assert!(m.pop_ready().is_none(), "waits for the other source");
        m.push(1, 0, &[0.8, -0.9, 0.2, -0.1]);
        let (pcm, start) = m.pop_ready().unwrap();
        assert_eq!(start, 0);
        assert_eq!(pcm[0], 1.0);
        assert_eq!(pcm[1], -1.0);
        assert!((pcm[2] - 0.3).abs() < 1e-6 && pcm[3].abs() < 1e-6);
        assert!(m.pop_ready().is_none());
    }

    #[test]
    fn mixer_passes_one_source_through_and_counts_an_idle_one_as_silence() {
        let mut m = Mixer::new(1);
        m.push(0, 0, &mono(0.5, 480));
        assert_eq!(m.pop_ready().unwrap().0, mono(0.5, 480));

        let mut m = Mixer::new(2);
        m.push(0, 0, &mono(0.5, 4_800)); // 100 ms of loopback
        // The mic produced nothing: idle-fill it up to 100 ms.
        m.idle(1, frames_to_ns(4_800, SR));
        let (pcm, _) = m.pop_ready().unwrap();
        assert_eq!(pcm.len(), 9_600);
        assert!(pcm.iter().all(|&s| s == 0.5));
    }

    #[test]
    fn mixer_aligns_sources_by_pts() {
        // Loopback starts at 0; the mic's first block starts 1500 frames (31 ms,
        // more than one AAC frame) later: its timeline gets 1500 frames of
        // silence, so both stay on the video clock.
        let mut m = Mixer::new(2);
        m.push(0, 0, &mono(0.25, 3_000));
        m.push(1, frames_to_ns(1_500, SR), &mono(0.5, 480));
        let (pcm, start) = m.pop_ready().unwrap();
        assert_eq!(start, 0);
        assert_eq!(pcm.len(), 1_980 * 2);
        assert!(pcm[..3_000].iter().all(|&s| s == 0.25), "mic still silent");
        assert!(pcm[3_000..].iter().all(|&s| s == 0.75), "both sources");
        // The next block starts exactly where this one ended.
        m.push(1, frames_to_ns(1_980, SR), &mono(0.0, 1_020));
        assert_eq!(m.pop_ready().unwrap().1, frames_to_ns(1_980, SR));
    }

    #[test]
    fn a_retired_source_stops_holding_the_output_back() {
        let mut m = Mixer::new(2);
        m.push(0, 0, &mono(0.5, 480));
        assert!(m.pop_ready().is_none());
        m.retire(1);
        assert_eq!(m.pop_ready().unwrap().0.len(), 960);
        m.reset();
        m.push(0, 0, &mono(0.5, 480));
        assert!(
            m.pop_ready().is_some(),
            "reset keeps retired sources retired"
        );
    }
}
