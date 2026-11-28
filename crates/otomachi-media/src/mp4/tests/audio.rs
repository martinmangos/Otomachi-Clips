//! The audio track.

use super::*;

/// AAC-LC frame duration at 48 kHz (1024 samples).
pub(super) const AAC_FRAME_NS: i64 = 21_333_333;

pub(super) const ASC_48K_STEREO: [u8; 2] = [0x11, 0x90];

pub(super) fn audio_config() -> AudioTrackConfig {
    AudioTrackConfig {
        sample_rate: 48_000,
        channels: 2,
        audio_specific_config: ASC_48K_STEREO.to_vec(),
        average_bitrate: 160_000,
    }
}

/// Stand-in for a raw AAC frame: distinct bytes per frame, 4 bytes long.
pub(super) fn aac_frame(i: usize) -> Vec<u8> {
    vec![0x21, i as u8, 0x55, 0xAA]
}

/// Writes `video_frames` H.264 frames (keyframe every `gop`) and
/// `audio_frames` AAC frames, merged by pts with video first on ties,
/// the way the engine feeds the writer.
pub(super) fn write_av(video_frames: usize, gop: usize, audio_frames: usize) -> Vec<u8> {
    let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
    w.add_audio_track(audio_config()).unwrap();
    let (mut v, mut a) = (0usize, 0usize);
    while v < video_frames || a < audio_frames {
        let v_pts = v as i64 * FRAME_NS;
        let a_pts = a as i64 * AAC_FRAME_NS;
        if a >= audio_frames || (v < video_frames && v_pts <= a_pts) {
            let key = v % gop == 0;
            w.write_sample(
                &sample_au(v, key),
                v_pts,
                Duration::from_nanos(FRAME_NS as u64),
                key,
            )
            .unwrap();
            v += 1;
        } else {
            w.write_audio_sample(
                &aac_frame(a),
                a_pts,
                Duration::from_nanos(AAC_FRAME_NS as u64),
            )
            .unwrap();
            a += 1;
        }
    }
    w.finish().unwrap().into_inner()
}

/// Payloads of the `trak` boxes of a file, in order.
pub(super) fn traks(bytes: &[u8]) -> Vec<Vec<u8>> {
    let moov = child(bytes, b"moov");
    boxes(moov)
        .into_iter()
        .filter(|(k, _)| k == b"trak")
        .map(|(_, p)| p.to_vec())
        .collect()
}

/// Total decode duration in ticks from `stts`.
pub(super) fn stts_total(stbl: &[u8]) -> u64 {
    let stts = child(stbl, b"stts");
    let count = u32_at(stts, 4) as usize;
    (0..count)
        .map(|i| u64::from(u32_at(stts, 8 + i * 8)) * u64::from(u32_at(stts, 12 + i * 8)))
        .sum()
}

pub(super) fn stsz_sizes(stbl: &[u8]) -> Vec<u32> {
    let stsz = child(stbl, b"stsz");
    let count = u32_at(stsz, 8) as usize;
    (0..count).map(|i| u32_at(stsz, 12 + i * 4)).collect()
}

/// Chunk offsets of `stco` or `co64`.
pub(super) fn chunk_offsets(stbl: &[u8]) -> Vec<u64> {
    if let Some(stco) = boxes(stbl).into_iter().find(|(k, _)| k == b"stco") {
        let p = stco.1;
        (0..u32_at(p, 4) as usize)
            .map(|i| u64::from(u32_at(p, 8 + i * 4)))
            .collect()
    } else {
        let p = child(stbl, b"co64");
        (0..u32_at(p, 4) as usize)
            .map(|i| u64::from_be_bytes(p[8 + i * 8..16 + i * 8].try_into().unwrap()))
            .collect()
    }
}

pub(super) fn stbl_of(trak: &[u8]) -> Vec<u8> {
    child(child(child(trak, b"mdia"), b"minf"), b"stbl").to_vec()
}

#[test]
pub(super) fn audio_track_is_a_second_soun_trak_with_mp4a_and_esds() {
    let bytes = write_av(60, 30, 100);
    assert_eq!(names(&bytes), ["ftyp", "mdat", "moov"]);
    let tracks = traks(&bytes);
    assert_eq!(tracks.len(), 2);

    let video = &tracks[0];
    let audio = &tracks[1];
    assert_eq!(&child(child(video, b"mdia"), b"hdlr")[8..12], b"vide");
    assert_eq!(&child(child(audio, b"mdia"), b"hdlr")[8..12], b"soun");

    // mdhd timescale: 90 kHz for video, the sample rate for audio.
    assert_eq!(u32_at(child(child(audio, b"mdia"), b"mdhd"), 12), 48_000);
    assert_eq!(u32_at(child(child(video, b"mdia"), b"mdhd"), 12), 90_000);

    // Media headers and sample tables: smhd and no stss for audio.
    let audio_minf = child(child(audio, b"mdia"), b"minf");
    assert_eq!(names(audio_minf), ["smhd", "dinf", "stbl"]);
    assert_eq!(
        names(&stbl_of(audio)),
        ["stsd", "stts", "stsc", "stsz", "stco"]
    );
    assert_eq!(
        names(&stbl_of(video)),
        ["stsd", "stts", "stss", "stsc", "stsz", "stco"]
    );

    // stsd -> mp4a (channels, samplerate 48000.0) -> esds with the ASC.
    let stbl = stbl_of(audio);
    let stsd = child(&stbl, b"stsd");
    let mp4a = child(&stsd[8..], b"mp4a");
    assert_eq!(u16::from_be_bytes([mp4a[16], mp4a[17]]), 2, "channelcount");
    assert_eq!(u32_at(mp4a, 24), 48_000 << 16, "samplerate 16.16");
    let esds = child(&mp4a[28..], b"esds");
    // DecoderSpecificInfo: tag 0x05, length 2, then the ASC.
    assert!(
        esds.windows(4).any(|w| w == [0x05, 0x02, 0x11, 0x90]),
        "ASC missing from esds: {esds:02x?}"
    );
    // Object type 0x40 (MPEG-4 audio) is the first byte of the decoder config.
    assert!(esds.contains(&0x40));
}

#[test]
pub(super) fn audio_sample_table_counts_sizes_and_ticks() {
    let bytes = write_av(60, 30, 100);
    let audio = traks(&bytes).remove(1);
    let stbl = stbl_of(&audio);
    let sizes = stsz_sizes(&stbl);
    assert_eq!(sizes, vec![4; 100]);
    // Every frame is 1024 samples at 48 kHz, so the track is 100 * 1024 ticks.
    assert_eq!(stts_total(&stbl), 100 * 1024);
    // The stts runs use 1024-tick deltas only (no collisions).
    let stts = child(&stbl, b"stts");
    assert_eq!(u32_at(stts, 4), 1, "one stts run");
    assert_eq!(u32_at(stts, 12), 1024);
}

#[test]
pub(super) fn audio_chunks_follow_the_video_gop_they_cover() {
    let bytes = write_av(60, 30, 100);
    let tracks = traks(&bytes);
    let video_stbl = stbl_of(&tracks[0]);
    let audio_stbl = stbl_of(&tracks[1]);
    let v_offsets = chunk_offsets(&video_stbl);
    let a_offsets = chunk_offsets(&audio_stbl);
    assert_eq!(v_offsets.len(), 2, "one chunk per GOP");
    assert_eq!(
        a_offsets.len(),
        2,
        "audio: one chunk per GOP boundary + tail"
    );

    let v_sizes = stsz_sizes(&video_stbl);
    let a_sizes = stsz_sizes(&audio_stbl);
    let v0_len: u64 = v_sizes[..30].iter().map(|&s| u64::from(s)).sum();
    let v1_len: u64 = v_sizes[30..].iter().map(|&s| u64::from(s)).sum();
    // Audio before video frame 30 (pts < 1.0 s): 47 frames; the rest is the tail.
    let a0_len: u64 = a_sizes[..47].iter().map(|&s| u64::from(s)).sum();
    let a1_len: u64 = a_sizes[47..].iter().map(|&s| u64::from(s)).sum();

    // File order: V0 | A0 | V1 | A1, each chunk directly after the previous one.
    assert_eq!(v_offsets[0] + v0_len, a_offsets[0], "A0 directly after V0");
    assert_eq!(a_offsets[0] + a0_len, v_offsets[1], "V1 directly after A0");
    assert_eq!(v_offsets[1] + v1_len, a_offsets[1], "A1 directly after V1");
    // The tail ends exactly at the end of mdat (moov follows it).
    let top = boxes(&bytes);
    let ftyp_len = u64::from(u32_at(&bytes, 0));
    let mdat_data_end = ftyp_len + 16 + top[1].1.len() as u64;
    assert_eq!(a_offsets[1] + a1_len, mdat_data_end);
}

#[test]
pub(super) fn audio_only_before_video_or_out_of_order_is_rejected() {
    let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
    // No audio track yet.
    assert!(
        w.write_audio_sample(&aac_frame(0), 0, Duration::from_nanos(AAC_FRAME_NS as u64))
            .is_err()
    );
    w.add_audio_track(audio_config()).unwrap();
    // Audio before the first video sample has no origin.
    assert!(
        w.write_audio_sample(&aac_frame(0), 0, Duration::from_nanos(AAC_FRAME_NS as u64))
            .is_err()
    );
    // Origin is the first video sample, here 1 s.
    w.write_sample(
        &sample_au(0, true),
        1_000_000_000,
        Duration::from_nanos(FRAME_NS as u64),
        true,
    )
    .unwrap();
    let dur = Duration::from_nanos(AAC_FRAME_NS as u64);
    assert!(
        w.write_audio_sample(&aac_frame(0), 999_999_999, dur)
            .is_err()
    );
    assert!(w.write_audio_sample(&[], 1_000_000_000, dur).is_err());
    w.write_audio_sample(&aac_frame(0), 1_000_000_000, dur)
        .unwrap();
    w.write_audio_sample(&aac_frame(1), 1_021_333_333, dur)
        .unwrap();
    assert!(
        w.write_audio_sample(&aac_frame(2), 1_010_000_000, dur)
            .is_err()
    );
    assert_eq!(w.audio_sample_count(), 0, "frames are counted once flushed");
    w.finish().unwrap();
}

#[test]
pub(super) fn add_audio_track_validates_config_and_order() {
    let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
    let mut bad = audio_config();
    bad.sample_rate = 0;
    assert!(w.add_audio_track(bad).is_err());
    let mut bad = audio_config();
    bad.sample_rate = 70_000;
    assert!(w.add_audio_track(bad).is_err());
    let mut bad = audio_config();
    bad.channels = 0;
    assert!(w.add_audio_track(bad).is_err());
    let mut bad = audio_config();
    bad.audio_specific_config.clear();
    assert!(w.add_audio_track(bad).is_err());
    w.add_audio_track(audio_config()).unwrap();
    assert!(w.add_audio_track(audio_config()).is_err(), "second track");

    let mut late = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
    late.write_sample(
        &sample_au(0, true),
        0,
        Duration::from_nanos(FRAME_NS as u64),
        true,
    )
    .unwrap();
    assert!(late.add_audio_track(audio_config()).is_err(), "after video");
}

#[test]
pub(super) fn audio_only_writer_without_frames_still_fails_finish() {
    let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
    w.add_audio_track(audio_config()).unwrap();
    assert!(w.finish().is_err(), "video is mandatory");
}
