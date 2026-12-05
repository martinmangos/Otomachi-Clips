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
    let pcm: Vec<_> = std::iter::from_fn(|| m.pop_ready())
        .flat_map(|(pcm, _)| pcm)
        .collect();
    assert_eq!(pcm.len(), 9_600);
    assert!(pcm.iter().all(|&s| s == 0.5));
}

#[test]
fn long_audio_gap_keeps_silence_sparse_and_preserves_pcm_at_the_boundary() {
    let mut m = Mixer::new(1);
    let gap = 500_000;
    let samples = mono(0.5, 1_024);
    m.push(0, frames_to_ns(gap, SR), &samples);

    let mut frames = 0;
    let mut signal = 0;
    while let Some((pcm, start)) = m.pop_ready() {
        assert_eq!(start, frames_to_ns(frames, SR));
        assert!(pcm.len() <= 8_192);
        let silent = ((gap - frames).max(0) as usize * 2).min(pcm.len());
        assert!(pcm[..silent].iter().all(|&s| s == 0.0));
        assert!(pcm[silent..].iter().all(|&s| s == 0.5));
        signal += pcm.len() - silent;
        frames += (pcm.len() / 2) as i64;
    }
    assert_eq!(frames, gap + 1_024);
    assert_eq!(signal, samples.len());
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
