use super::*;
use std::io::Cursor;

const SPS: [u8; 8] = [0x67, 0x4D, 0x40, 0x1E, 0x9A, 0x66, 0x02, 0x80];
const PPS: [u8; 4] = [0x68, 0xEE, 0x3C, 0x80];
/// IDR NAL unit (header byte included, no start code).
const IDR_NAL: [u8; 7] = [0x65, 1, 2, 3, 4, 5, 6];
const FRAME_NS: i64 = 33_333_333;

fn codec_config() -> Vec<u8> {
    let mut c = vec![0, 0, 0, 1];
    c.extend_from_slice(&SPS);
    c.extend_from_slice(&[0, 0, 0, 1]);
    c.extend_from_slice(&PPS);
    c
}

/// Splits a sequence of ISO boxes into (fourcc, payload) pairs. Asserts the
/// sizes tile the buffer exactly.
fn boxes(data: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        assert!(pos + 8 <= data.len(), "truncated box header at {pos}");
        let size = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        let kind: [u8; 4] = data[pos + 4..pos + 8].try_into().unwrap();
        let (header, total) = if size == 1 {
            let large = u64::from_be_bytes(data[pos + 8..pos + 16].try_into().unwrap());
            (16, large as usize)
        } else {
            (8, size)
        };
        assert!(total >= header, "box {kind:?} too small");
        assert!(pos + total <= data.len(), "box {kind:?} overflows file");
        out.push((kind, &data[pos + header..pos + total]));
        pos += total;
    }
    out
}

fn child<'a>(data: &'a [u8], kind: &[u8; 4]) -> &'a [u8] {
    boxes(data)
        .into_iter()
        .find(|(k, _)| k == kind)
        .unwrap_or_else(|| panic!("box {kind:?} not found"))
        .1
}

fn names(data: &[u8]) -> Vec<String> {
    boxes(data)
        .into_iter()
        .map(|(k, _)| String::from_utf8_lossy(&k).into_owned())
        .collect()
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(data[at..at + 4].try_into().unwrap())
}

/// Annex-B access unit: keyframes carry AUD + SPS + PPS + IDR (the first
/// three must be stripped); other frames are a single non-IDR slice.
fn sample_au(i: usize, keyframe: bool) -> Vec<u8> {
    if keyframe {
        let mut au = vec![0, 0, 0, 1, 0x09, 0xF0]; // AUD
        au.extend_from_slice(&[0, 0, 0, 1]);
        au.extend_from_slice(&SPS);
        au.extend_from_slice(&[0, 0, 0, 1]);
        au.extend_from_slice(&PPS);
        au.extend_from_slice(&[0, 0, 0, 1]);
        au.extend_from_slice(&IDR_NAL);
        au
    } else {
        vec![0, 0, 0, 1, 0x41, 9, 8, 7, 6, i as u8]
    }
}

fn write_gop(frames: usize) -> Vec<u8> {
    let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
    for i in 0..frames {
        let pts = i as i64 * FRAME_NS;
        w.write_sample(
            &sample_au(i, i == 0),
            pts,
            Duration::from_nanos(FRAME_NS as u64),
            i == 0,
        )
        .unwrap();
    }
    w.finish().unwrap().into_inner()
}

#[test]
fn top_level_boxes_are_ftyp_mdat_moov_and_tile_the_file() {
    let bytes = write_gop(3);
    assert_eq!(names(&bytes), ["ftyp", "mdat", "moov"]);

    let top = boxes(&bytes);
    let ftyp = top[0].1;
    assert_eq!(&ftyp[..4], b"isom");
    assert!(ftyp.windows(4).any(|w| w == b"avc1"));

    // mdat payload = AVCC samples only: the IDR without AUD/SPS/PPS
    // (4 + 7 bytes), then two P frames (4 + 6 bytes each).
    let idr_avcc = [0, 0, 0, 7, 0x65, 1, 2, 3, 4, 5, 6];
    let mdat = top[1].1;
    assert_eq!(&mdat[..11], &idr_avcc);
    assert_eq!(mdat.len(), 11 + 2 * 10);
}

#[test]
fn moov_tree_has_expected_children_in_order() {
    let bytes = write_gop(4);
    let moov = child(&bytes, b"moov");
    assert_eq!(names(moov), ["mvhd", "trak"]);
    let trak = child(moov, b"trak");
    assert_eq!(names(trak), ["tkhd", "mdia"]);
    let mdia = child(trak, b"mdia");
    assert_eq!(names(mdia), ["mdhd", "hdlr", "minf"]);
    let minf = child(mdia, b"minf");
    assert_eq!(names(minf), ["vmhd", "dinf", "stbl"]);
    let stbl = child(minf, b"stbl");
    assert_eq!(
        names(stbl),
        ["stsd", "stts", "stss", "stsc", "stsz", "stco"]
    );

    let hdlr = child(mdia, b"hdlr");
    assert_eq!(&hdlr[4..8], &[0, 0, 0, 0]);
    assert_eq!(&hdlr[8..12], b"vide");

    let stsd = child(stbl, b"stsd");
    let avc1 = boxes(&stsd[8..]).remove(0);
    assert_eq!(&avc1.0, b"avc1");
    // width/height sit after 6 reserved + 2 data_reference_index + 16 pre_defined.
    assert_eq!(u16::from_be_bytes([avc1.1[24], avc1.1[25]]), 640);
    assert_eq!(u16::from_be_bytes([avc1.1[26], avc1.1[27]]), 360);
    // The colour the frames really have: nclx, BT.709 x3, limited range.
    assert_eq!(
        child(&avc1.1[78..], b"colr"),
        b"nclx\x00\x01\x00\x01\x00\x01\x00"
    );
    let avcc = child(&avc1.1[78..], b"avcC");
    assert_eq!(&avcc[..4], &[1, 0x4D, 0x40, 0x1E]);
    assert_eq!(avcc[4], 0xFF);
    assert_eq!(avcc[5], 0xE1);
}

#[test]
fn sample_table_counts_sizes_and_sync_samples() {
    let bytes = write_gop(4);
    let stbl = child(
        child(
            child(child(child(&bytes, b"moov"), b"trak"), b"mdia"),
            b"minf",
        ),
        b"stbl",
    );

    // stsz: version/flags, sample_size=0, sample_count, then sizes.
    let stsz = child(stbl, b"stsz");
    assert_eq!(u32_at(stsz, 4), 0);
    assert_eq!(u32_at(stsz, 8), 4);
    assert_eq!(u32_at(stsz, 12), 11);
    assert_eq!(u32_at(stsz, 16), 10);
    assert_eq!(u32_at(stsz, 20), 10);
    assert_eq!(u32_at(stsz, 24), 10);

    // stss: only the first (IDR) sample is a sync sample.
    let stss = child(stbl, b"stss");
    assert_eq!(u32_at(stss, 4), 1);
    assert_eq!(u32_at(stss, 8), 1);

    // stco: one chunk, starting right after ftyp (32) + mdat header (16).
    let stco = child(stbl, b"stco");
    assert_eq!(u32_at(stco, 4), 1);
    assert_eq!(u32_at(stco, 8), 48);
}

#[test]
fn timing_follows_pts_and_rebases_to_zero() {
    let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
    // Start at a non-zero pts: the file timeline must still begin at 0.
    let base = 5_000_000_000i64;
    for i in 0..3 {
        w.write_sample(
            &sample_au(i, i == 0),
            base + i as i64 * FRAME_NS,
            Duration::from_nanos(FRAME_NS as u64),
            i == 0,
        )
        .unwrap();
    }
    let bytes = w.finish().unwrap().into_inner();
    let mdhd = child(
        child(child(child(&bytes, b"moov"), b"trak"), b"mdia"),
        b"mdhd",
    );
    assert_eq!(u32_at(mdhd, 12), MEDIA_TIMESCALE);
    // 3 frames x 3000 ticks at 90 kHz (33.333 ms each).
    assert_eq!(u32_at(mdhd, 16), 9000);

    let stts = child(
        child(
            child(
                child(child(child(&bytes, b"moov"), b"trak"), b"mdia"),
                b"minf",
            ),
            b"stbl",
        ),
        b"stts",
    );
    assert_eq!(u32_at(stts, 4), 1); // one run
    assert_eq!(u32_at(stts, 8), 3); // three samples
    assert_eq!(u32_at(stts, 12), 3000); // 3000 ticks each
}

#[test]
fn variable_frame_gaps_are_reflected_in_stts() {
    let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
    let pts = [0i64, 33_333_333, 100_000_000];
    for (i, p) in pts.iter().enumerate() {
        w.write_sample(
            &sample_au(i, i == 0),
            *p,
            Duration::from_nanos(33_333_333),
            i == 0,
        )
        .unwrap();
    }
    let bytes = w.finish().unwrap().into_inner();
    let stts = child(
        child(
            child(
                child(child(child(&bytes, b"moov"), b"trak"), b"mdia"),
                b"minf",
            ),
            b"stbl",
        ),
        b"stts",
    );
    // deltas: 3000, 6000 (gap), 3000 (last, packet duration).
    assert_eq!(u32_at(stts, 4), 3);
    assert_eq!((u32_at(stts, 8), u32_at(stts, 12)), (1, 3000));
    assert_eq!((u32_at(stts, 16), u32_at(stts, 20)), (1, 6000));
    assert_eq!((u32_at(stts, 24), u32_at(stts, 28)), (1, 3000));
}

#[test]
fn colliding_pts_still_give_strictly_positive_stts_deltas() {
    let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
    // Equal pts, then pts less than one 90 kHz tick (11.1 us) apart.
    let pts = [0i64, 0, 3_000, 33_333_333, 33_333_333, 66_666_666];
    for (i, p) in pts.iter().enumerate() {
        w.write_sample(
            &sample_au(i, i == 0),
            *p,
            Duration::from_nanos(FRAME_NS as u64),
            i == 0,
        )
        .unwrap();
    }
    let bytes = w.finish().unwrap().into_inner();
    let stts = child(
        child(
            child(
                child(child(child(&bytes, b"moov"), b"trak"), b"mdia"),
                b"minf",
            ),
            b"stbl",
        ),
        b"stts",
    );
    let runs = u32_at(stts, 4) as usize;
    let mut deltas = Vec::new();
    for r in 0..runs {
        let (count, delta) = (u32_at(stts, 8 + r * 8), u32_at(stts, 12 + r * 8));
        deltas.extend(std::iter::repeat_n(delta, count as usize));
    }
    assert_eq!(deltas.len(), pts.len());
    assert!(deltas.iter().all(|&d| d >= 1), "deltas: {deltas:?}");
    // Every later sample keeps its nominal dts when it is already ahead.
    let dts: Vec<u32> = deltas
        .iter()
        .scan(0, |acc, d| {
            let cur = *acc;
            *acc += d;
            Some(cur)
        })
        .collect();
    assert!(dts.windows(2).all(|w| w[0] < w[1]), "dts: {dts:?}");
    assert_eq!(dts[3], 3000);
}

#[test]
fn chunks_start_at_keyframes() {
    let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
    for i in 0..5 {
        let key = i == 0 || i == 3;
        w.write_sample(
            &sample_au(i, key),
            i as i64 * FRAME_NS,
            Duration::from_nanos(FRAME_NS as u64),
            key,
        )
        .unwrap();
    }
    let bytes = w.finish().unwrap().into_inner();
    let stbl = child(
        child(
            child(child(child(&bytes, b"moov"), b"trak"), b"mdia"),
            b"minf",
        ),
        b"stbl",
    );
    let stsc = child(stbl, b"stsc");
    // Two chunks: [3 samples], [2 samples] -> two runs.
    assert_eq!(u32_at(stsc, 4), 2);
    assert_eq!(&stsc[8..20], &[0, 0, 0, 1, 0, 0, 0, 3, 0, 0, 0, 1]);
    assert_eq!(&stsc[20..32], &[0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 1]);
    let stss = child(stbl, b"stss");
    assert_eq!(u32_at(stss, 4), 2);
    assert_eq!((u32_at(stss, 8), u32_at(stss, 12)), (1, 4));
    assert_eq!(
        names(stbl),
        ["stsd", "stts", "stss", "stsc", "stsz", "stco"]
    );
}

#[test]
fn mdat_largesize_matches_payload() {
    let bytes = write_gop(3);
    let mdat_pos = 32;
    let large = u64::from_be_bytes(bytes[mdat_pos + 8..mdat_pos + 16].try_into().unwrap());
    let top = boxes(&bytes);
    assert_eq!(large as usize, 16 + top[1].1.len());
    assert_eq!(&bytes[mdat_pos + 4..mdat_pos + 8], b"mdat");
}

#[test]
fn rejects_non_keyframe_first_sample() {
    let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
    let err = w
        .write_sample(&sample_au(1, false), 0, Duration::from_millis(33), false)
        .unwrap_err();
    assert!(matches!(err, OtomachiError::Media(m) if m.contains("keyframe")));
}

#[test]
fn rejects_decreasing_pts_and_empty_output() {
    let mut w = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
    w.write_sample(&sample_au(0, true), 100, Duration::from_millis(33), true)
        .unwrap();
    let err = w
        .write_sample(&sample_au(1, false), 50, Duration::from_millis(33), false)
        .unwrap_err();
    assert!(matches!(err, OtomachiError::Media(m) if m.contains("non-monotonic")));

    let empty = Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &codec_config()).unwrap();
    assert!(matches!(
        empty.finish().unwrap_err(),
        OtomachiError::Media(_)
    ));
}

#[test]
fn rejects_codec_config_without_parameter_sets_and_bad_dimensions() {
    assert!(Mp4Writer::new(Cursor::new(Vec::new()), 640, 360, &[0, 0, 0, 1, 0x65]).is_err());
    assert!(Mp4Writer::new(Cursor::new(Vec::new()), 0, 360, &codec_config()).is_err());
    assert!(Mp4Writer::new(Cursor::new(Vec::new()), 70_000, 360, &codec_config()).is_err());
}

#[test]
fn chunk_offsets_use_stco_then_co64_beyond_4gib() {
    let small = [ChunkRecord {
        offset: 48,
        samples: 1,
    }];
    let small_box = chunk_offset_box(&small);
    assert_eq!(&small_box[4..8], b"stco");
    // size (4) + type (4) + version/flags (4) + count (4) -> first offset.
    assert_eq!(u32_at(&small_box, 16), 48);

    let big = [
        ChunkRecord {
            offset: 48,
            samples: 1,
        },
        ChunkRecord {
            offset: 5_000_000_000,
            samples: 1,
        },
    ];
    let big_box = chunk_offset_box(&big);
    assert_eq!(&big_box[4..8], b"co64");
    // size (4) + type (4) + version/flags (4) + count (4) + 2 x u64.
    assert_eq!(big_box.len(), 8 + 4 + 4 + 16);
    assert_eq!(&big_box[16..24], &48u64.to_be_bytes());
    assert_eq!(&big_box[24..32], &5_000_000_000u64.to_be_bytes());
}

/// HEVC and AV1 write their own ftyp brand, sample entry and config box,
/// store only the stripped samples and list keyframes in `stss`.
#[test]
fn hevc_and_av1_sample_entries() {
    let hevc_config = [
        &[0, 0, 0, 1][..],
        &[0x40, 0x01, 0x0c, 0x01],
        &[0, 0, 0, 1],
        &[
            0x42, 0x01, 0x01, 0x01, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0, 0x5d, 0xa0, 0x02,
            0x80, 0x80, 0x2e, 0x1f, 0x13, 0x96, 0xb4, 0xa4, 0x21,
        ],
        &[0, 0, 0, 1],
        &[0x44, 0x01, 0xc0],
    ]
    .concat();
    let hevc_au = [
        &[0, 0, 0, 1][..],
        &[0x44, 0x01, 0xc0],
        &[0, 0, 0, 1],
        &[0x26, 1, 0xAF],
    ]
    .concat();
    let av1_tu = [&[0x12, 0x00][..], &[0x32, 0x02, 0xAA, 0xBB]].concat();

    for (codec, config, sample, entry, record, stored) in [
        (
            Codec::Hevc,
            hevc_config,
            hevc_au,
            b"hvc1",
            b"hvcC",
            vec![0, 0, 0, 3, 0x26, 1, 0xAF],
        ),
        (
            Codec::Av1,
            crate::av1::sample_seq_header(),
            av1_tu,
            b"av01",
            b"av1C",
            vec![0x32, 0x02, 0xAA, 0xBB],
        ),
    ] {
        let bytes = finish_with(codec, &config, &sample);
        let top = boxes(&bytes);
        assert!(top[0].1.windows(4).any(|x| x == entry), "{codec:?} brand");
        assert_eq!(&top[1].1[..stored.len()], &stored[..], "{codec:?} sample");
        let moov = child(&bytes, b"moov");
        let stbl = child(
            child(child(child(moov, b"trak"), b"mdia"), b"minf"),
            b"stbl",
        );
        let stsd = child(stbl, b"stsd");
        let entry_box = boxes(&stsd[8..]).remove(0);
        assert_eq!(&entry_box.0, entry);
        assert!(!child(&entry_box.1[78..], record).is_empty());
        assert_eq!(
            &child(&entry_box.1[78..], b"colr")[..4],
            b"nclx",
            "{codec:?}"
        );
        // entry_count 1, sync sample 1 only.
        assert_eq!(&child(stbl, b"stss")[4..], &[0, 0, 0, 1, 0, 0, 0, 1]);
    }
}

fn finish_with(codec: Codec, config: &[u8], sample: &[u8]) -> Vec<u8> {
    let mut w =
        Mp4Writer::new_with_codec(Cursor::new(Vec::new()), 640, 360, codec, config).unwrap();
    let dur = Duration::from_nanos(FRAME_NS as u64);
    w.write_sample(sample, 0, dur, true).unwrap();
    w.write_sample(sample, FRAME_NS, dur, false).unwrap();
    w.finish().unwrap().into_inner()
}

mod audio;
