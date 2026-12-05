//! Mixing several sources into one 48 kHz stereo timeline.

use std::collections::VecDeque;

use super::*;

/// Keep each output allocation at most four AAC frames of stereo PCM.
const MIX_BATCH_FRAMES: i64 = 4 * AAC_FRAME_SAMPLES;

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
pub(super) struct Track {
    timeline: AudioTimeline,
    /// Only captured samples. Gaps between blocks are silence.
    queue: VecDeque<PcmBlock>,
    /// A retired track (device lost) no longer holds the output back.
    live: bool,
}

#[derive(Debug)]
struct PcmBlock {
    start: i64,
    samples: Box<[f32]>,
}

impl PcmBlock {
    fn end(&self) -> i64 {
        self.start + (self.samples.len() / 2) as i64
    }
}

impl Track {
    fn mix(&mut self, out: &mut [f32], start: i64, end: i64) {
        while let Some(block) = self.queue.front().filter(|block| block.start < end) {
            let from = block.start.max(start);
            let to = block.end().min(end);
            if from < to {
                let dst = ((from - start) as usize) * 2;
                let src = ((from - block.start) as usize) * 2;
                let len = ((to - from) as usize) * 2;
                for (target, &sample) in out[dst..dst + len]
                    .iter_mut()
                    .zip(&block.samples[src..src + len])
                {
                    *target += sample;
                }
            }
            if block.end() > end {
                break;
            }
            self.queue.pop_front();
        }
    }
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
            queue: VecDeque::new(),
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
            t.queue = VecDeque::new();
        }
    }

    /// Adds a stereo block of `source` whose first frame is at `pts_ns` from the origin.
    pub fn push(&mut self, source: usize, pts_ns: i64, stereo: &[f32]) {
        let frames = (stereo.len() / 2) as u64;
        let track = &mut self.tracks[source];
        let placement = track.timeline.place(pts_ns, frames);
        let skip = usize::try_from(placement.skip_frames).unwrap_or(0) * 2;
        let samples = &stereo[skip..(frames as usize) * 2];
        if !samples.is_empty() {
            track.queue.push_back(PcmBlock {
                start: track.timeline.position() - (samples.len() / 2) as i64,
                samples: samples.into(),
            });
        }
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
        let end = self
            .tracks
            .iter()
            .filter(|t| t.live)
            .map(|t| t.timeline.position())
            .min()?
            .min(self.out_frames + MIX_BATCH_FRAMES);
        if end <= self.out_frames {
            return None;
        }
        let mut out = vec![0.0_f32; ((end - self.out_frames) as usize) * 2];
        for t in &mut self.tracks {
            t.mix(&mut out, self.out_frames, end);
        }
        for o in &mut out {
            *o = o.clamp(-1.0, 1.0);
        }
        let start = frames_to_ns(self.out_frames, i64::from(MIX_SAMPLE_RATE));
        self.out_frames = end;
        Some((out, start))
    }
}
