use super::*;

#[test]
fn contains_nal_detects_types() {
    assert!(contains_nal(&[0, 0, 0, 1, 0x67, 1, 2], 7));
    assert!(contains_nal(&[0, 0, 1, 0x65], 5));
    assert!(!contains_nal(&[0, 0, 0, 1, 0x41, 9], 7));
}

#[test]
fn trailing_zero_padding_is_trimmed_only_from_annex_b() {
    // A slice ending in its stop bit, then rate-control padding.
    let unit = [0, 0, 0, 1, 0x41, 0x00, 0x00, 0x03, 0x80];
    let mut padded = unit.to_vec();
    padded.resize(4096, 0);
    for codec in [Codec::H264, Codec::Hevc] {
        assert_eq!(len_without_padding(codec, &padded), unit.len());
        assert_eq!(len_without_padding(codec, &unit), unit.len());
        assert_eq!(len_without_padding(codec, &[0; 8]), 0);
        assert_eq!(len_without_padding(codec, &[]), 0);
    }
    assert_eq!(len_without_padding(Codec::Av1, &padded), padded.len());
}

#[test]
fn ivf_framing_is_measured_only_when_the_size_matches() {
    let unit = [0x12, 0x00, 0x32, 0x01, 0xAA];
    let mut frame = vec![5, 0, 0, 0, 33, 0, 0, 0, 0, 0, 0, 0];
    frame.extend_from_slice(&unit);
    assert_eq!(ivf_prefix_len(&frame), 12);
    // File header: magic, version 0, header length 32.
    let mut first = b"DKIF".to_vec();
    first.extend_from_slice(&[0, 0, 32, 0]);
    first.resize(32, 0);
    first.extend_from_slice(&frame);
    assert_eq!(ivf_prefix_len(&first), 44);
    // A bare temporal unit, a truncated frame and a lone magic stay intact.
    assert_eq!(ivf_prefix_len(&unit), 0);
    assert_eq!(ivf_prefix_len(&frame[..frame.len() - 1]), 0);
    assert_eq!(ivf_prefix_len(b"DKIF"), 0);
}

#[test]
fn keyframe_and_config_detection_per_codec() {
    // HEVC: IDR_W_RADL (19) is `0x26 0x01`, TRAIL_R (1) is `0x02 0x01`.
    let idr = [0, 0, 0, 1, 0x26, 0x01, 0xAF];
    let trail = [0, 0, 0, 1, 0x02, 0x01, 0xAF];
    assert!(bitstream_is_keyframe(Codec::Hevc, &idr));
    assert!(!bitstream_is_keyframe(Codec::Hevc, &trail));
    let au = [
        0, 0, 0, 1, 0x40, 0x01, 1, 0, 0, 0, 1, 0x42, 0x01, 2, 0, 0, 0, 1, 0x44, 0x01, 3, 0, 0, 0,
        1, 0x26, 0x01, 9,
    ];
    let cfg = inband_codec_config(Codec::Hevc, &au).unwrap();
    assert_eq!(
        cfg,
        [
            0, 0, 0, 1, 0x40, 0x01, 1, 0, 0, 0, 1, 0x42, 0x01, 2, 0, 0, 0, 1, 0x44, 0x01, 3
        ]
    );
    // AV1: temporal delimiter + sequence header (type 1) + frame (type 6).
    let tu = [0x12, 0x00, 0x0A, 0x02, 0xAA, 0xBB, 0x32, 0x01, 0xCC];
    assert!(bitstream_is_keyframe(Codec::Av1, &tu));
    assert_eq!(
        inband_codec_config(Codec::Av1, &tu).unwrap(),
        [0x0A, 0x02, 0xAA, 0xBB]
    );
    assert!(!bitstream_is_keyframe(
        Codec::Av1,
        &[0x12, 0x00, 0x32, 0x01, 0xCC]
    ));
}

#[test]
fn a_stream_needs_every_parameter_set() {
    let nal = |header: &[u8]| [&[0u8, 0, 0, 1][..], header, &[0xAA]].concat();
    let (sps, pps) = (nal(&[0x67]), nal(&[0x68]));
    assert!(config_is_complete(
        Codec::H264,
        &[sps.clone(), pps.clone()].concat()
    ));
    assert!(!config_is_complete(Codec::H264, &sps));
    assert!(!config_is_complete(Codec::H264, &pps));
    // HEVC NAL types 32 (VPS), 33 (SPS), 34 (PPS).
    let hevc = [nal(&[0x40, 0x01]), nal(&[0x42, 0x01]), nal(&[0x44, 0x01])];
    assert!(config_is_complete(Codec::Hevc, &hevc.concat()));
    assert!(!config_is_complete(Codec::Hevc, &hevc[1..].concat()));
    // AV1: a sequence header OBU (type 1), not a temporal delimiter.
    assert!(config_is_complete(Codec::Av1, &[0x0A, 0x02, 0xAA, 0xBB]));
    assert!(!config_is_complete(Codec::Av1, &[0x12, 0x00]));
    assert!(!config_is_complete(Codec::H264, &[]));
}
