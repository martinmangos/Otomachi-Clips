//! Building the ISO BMFF boxes.

use super::*;

/// Decode-time deltas per sample. Uses dts differences, so the timeline matches
/// the capture timing; the last sample (and any zero delta) uses its packet
/// duration.
///
/// Every delta is at least 1 tick: samples whose rounded dts would not advance
/// (equal pts, or pts closer than one tick) are pushed one tick forward so the
/// stored dts stay strictly increasing.
pub(super) fn sample_deltas(samples: &[SampleRecord]) -> Vec<u32> {
    let mut deltas = Vec::with_capacity(samples.len());
    // Strictly increasing dts actually stored in the file.
    let mut cur = 0i64;
    for (i, s) in samples.iter().enumerate() {
        let delta = match samples.get(i + 1) {
            Some(next) => {
                // Next stored dts: its nominal dts, but always after `cur`.
                let next_dts = next.dts.max(cur + 1);
                // Nominal gaps keep the timeline aligned with pts; only
                // collisions are nudged.
                let d = next_dts - cur;
                if d > 0 { d } else { 1 }
            }
            None => s.duration.max(1),
        };
        cur += delta;
        deltas.push(u32::try_from(delta).unwrap_or(u32::MAX));
    }
    deltas
}

pub(super) fn ticks_to_ms(ticks: u64, timescale: u32) -> u32 {
    u32::try_from(ticks * u64::from(MOVIE_TIMESCALE) / u64::from(timescale.max(1)))
        .unwrap_or(u32::MAX)
}

pub(super) fn io_err(error: std::io::Error) -> OtomachiError {
    OtomachiError::Storage(format!("MP4 write failed: {error}"))
}

pub(super) fn dimension(value: u32, what: &str) -> Result<u16, OtomachiError> {
    u16::try_from(value)
        .ok()
        .filter(|v| *v > 0)
        .ok_or_else(|| OtomachiError::Media(format!("invalid MP4 {what}: {value}")))
}

/// Converts nanoseconds to media ticks of the video track (90 kHz).
pub(super) fn nanos_to_ticks(nanos: i128) -> i64 {
    nanos_to_ticks_at(nanos, MEDIA_TIMESCALE)
}

/// Converts nanoseconds to ticks of `timescale`, rounding to nearest.
pub(super) fn nanos_to_ticks_at(nanos: i128, timescale: u32) -> i64 {
    let scaled = nanos
        .saturating_mul(i128::from(timescale))
        .saturating_add(500_000_000);
    i64::try_from(scaled / 1_000_000_000).unwrap_or(i64::MAX)
}

pub(super) fn count_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Plain box: `u32 size | fourcc | body`.
pub(super) fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let size = u32::try_from(body.len() + 8).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(body.len() + 8);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

/// Full box: plain box whose body starts with `u8 version | u24 flags`.
pub(super) fn full_box(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut content = Vec::with_capacity(body.len() + 4);
    content.push(version);
    content.extend_from_slice(&flags.to_be_bytes()[1..]);
    content.extend_from_slice(body);
    boxed(kind, &content)
}

pub(super) fn push_u32s(out: &mut Vec<u8>, values: &[u32]) {
    for value in values {
        out.extend_from_slice(&value.to_be_bytes());
    }
}

pub(super) fn ftyp_box(codec: Codec) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(b"isom");
    body.extend_from_slice(&0x200u32.to_be_bytes());
    let (sample_entry, _) = sample_entry_boxes(codec);
    for brand in [b"isom", b"iso2", sample_entry, b"mp41"] {
        body.extend_from_slice(brand);
    }
    boxed(b"ftyp", &body)
}

/// `mvhd`. `next_track_id` is 2 for video only, 3 with an audio track.
pub(super) fn mvhd_box(duration_ms: u32, next_track_id: u32) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&0u32.to_be_bytes()); // creation_time
    b.extend_from_slice(&0u32.to_be_bytes()); // modification_time
    b.extend_from_slice(&MOVIE_TIMESCALE.to_be_bytes());
    b.extend_from_slice(&duration_ms.to_be_bytes());
    b.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate 1.0
    b.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
    b.extend_from_slice(&[0; 10]); // reserved
    push_u32s(&mut b, &UNITY_MATRIX);
    b.extend_from_slice(&[0; 24]); // pre_defined
    b.extend_from_slice(&next_track_id.to_be_bytes());
    full_box(b"mvhd", 0, 0, &b)
}

/// `tkhd`. `volume` is 0 for video and 0x0100 (1.0) for audio.
pub(super) fn tkhd_box(
    track_id: u32,
    duration_ms: u32,
    width: u16,
    height: u16,
    volume: u16,
) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&0u32.to_be_bytes()); // creation_time
    b.extend_from_slice(&0u32.to_be_bytes()); // modification_time
    b.extend_from_slice(&track_id.to_be_bytes());
    b.extend_from_slice(&0u32.to_be_bytes()); // reserved
    b.extend_from_slice(&duration_ms.to_be_bytes());
    b.extend_from_slice(&[0; 8]); // reserved
    b.extend_from_slice(&0u16.to_be_bytes()); // layer
    b.extend_from_slice(&0u16.to_be_bytes()); // alternate_group
    b.extend_from_slice(&volume.to_be_bytes());
    b.extend_from_slice(&0u16.to_be_bytes()); // reserved
    push_u32s(&mut b, &UNITY_MATRIX);
    b.extend_from_slice(&(u32::from(width) << 16).to_be_bytes());
    b.extend_from_slice(&(u32::from(height) << 16).to_be_bytes());
    // flags: track_enabled | track_in_movie
    full_box(b"tkhd", 0, 0x0000_0003, &b)
}

/// `mdhd` with the given media timescale.
pub(super) fn mdhd_box(timescale: u32, duration: u32) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&0u32.to_be_bytes()); // creation_time
    b.extend_from_slice(&0u32.to_be_bytes()); // modification_time
    b.extend_from_slice(&timescale.to_be_bytes());
    b.extend_from_slice(&duration.to_be_bytes());
    b.extend_from_slice(&LANGUAGE_UND.to_be_bytes());
    b.extend_from_slice(&0u16.to_be_bytes()); // pre_defined
    full_box(b"mdhd", 0, 0, &b)
}

/// `hdlr` for `handler` ("vide" or "soun") with a NUL-terminated name.
pub(super) fn hdlr_box(handler: &[u8; 4], name: &str) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&0u32.to_be_bytes()); // pre_defined
    b.extend_from_slice(handler);
    b.extend_from_slice(&[0; 12]); // reserved
    b.extend_from_slice(name.as_bytes());
    b.push(0);
    full_box(b"hdlr", 0, 0, &b)
}

/// `vmhd`: graphicsmode (u16) + opcolor (3 x u16); flags = 1.
pub(super) fn vmhd_box() -> Vec<u8> {
    full_box(b"vmhd", 0, 1, &[0; 8])
}

/// `smhd`: balance (i16) + reserved (u16).
pub(super) fn smhd_box() -> Vec<u8> {
    full_box(b"smhd", 0, 0, &[0; 4])
}

/// `minf` with a media header (`vmhd` or `smhd`), a self-contained `dinf` and `stbl`.
pub(super) fn minf_box(media_header: Vec<u8>, stbl: &[u8]) -> Vec<u8> {
    // dinf/dref with one self-contained "url " entry (flags = 1).
    let url = full_box(b"url ", 0, 1, &[]);
    let mut dref_body = 1u32.to_be_bytes().to_vec();
    dref_body.extend_from_slice(&url);
    let dinf = boxed(b"dinf", &full_box(b"dref", 0, 0, &dref_body));
    boxed(b"minf", &[media_header, dinf, stbl.to_vec()].concat())
}

/// `stbl` from its sample description and the per-sample tables. `sync` adds
/// `stss` (video: only keyframes are sync samples; audio omits it).
pub(super) fn sample_table(
    stsd: Vec<u8>,
    samples: &[SampleRecord],
    deltas: &[u32],
    chunks: &[ChunkRecord],
    sync: bool,
) -> Vec<u8> {
    let stts = stts_box(deltas);
    let stsc = stsc_box(chunks);
    let stsz = stsz_box(samples);
    let stco = chunk_offset_box(chunks);
    let mut parts = vec![stsd, stts];
    if sync {
        parts.push(stss_box(samples));
    }
    parts.extend([stsc, stsz, stco]);
    boxed(b"stbl", &parts.concat())
}

/// MPEG-4 descriptor: tag, expandable length (7 bits per byte), body.
pub(super) fn descriptor(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut len = body.len();
    let mut size = vec![(len & 0x7f) as u8];
    len >>= 7;
    while len > 0 {
        size.push((len & 0x7f) as u8 | 0x80);
        len >>= 7;
    }
    size.reverse();
    let mut out = vec![tag];
    out.extend_from_slice(&size);
    out.extend_from_slice(body);
    out
}

/// `esds` (ISO/IEC 14496-1): ES descriptor with an MPEG-4 audio decoder config
/// (object type 0x40, stream type audio) carrying the AudioSpecificConfig.
pub(super) fn esds_box(config: &AudioTrackConfig) -> Vec<u8> {
    let mut decoder = vec![0x40, 0x15]; // Audio ISO/IEC 14496-3; streamType 5 << 2 | reserved 1
    decoder.extend_from_slice(&[0, 0, 0]); // bufferSizeDB
    decoder.extend_from_slice(&config.average_bitrate.to_be_bytes()); // maxBitrate
    decoder.extend_from_slice(&config.average_bitrate.to_be_bytes()); // avgBitrate
    decoder.extend_from_slice(&descriptor(0x05, &config.audio_specific_config));
    let mut es = vec![0, 0, 0]; // ES_ID 0, flags 0
    es.extend_from_slice(&descriptor(0x04, &decoder));
    es.extend_from_slice(&descriptor(0x06, &[0x02])); // SLConfig: predefined MP4
    full_box(b"esds", 0, 0, &descriptor(0x03, &es))
}

/// `stsd` with one `mp4a` AudioSampleEntry (ISO/IEC 14496-12 §12.2.3).
pub(super) fn stsd_audio_box(config: &AudioTrackConfig) -> Vec<u8> {
    // 28 bytes before the child boxes.
    let mut mp4a = vec![0u8; 6]; // reserved
    mp4a.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
    mp4a.extend_from_slice(&[0; 8]); // reserved
    mp4a.extend_from_slice(&config.channels.to_be_bytes());
    mp4a.extend_from_slice(&16u16.to_be_bytes()); // samplesize
    mp4a.extend_from_slice(&[0; 4]); // pre_defined + reserved
    mp4a.extend_from_slice(&(config.sample_rate << 16).to_be_bytes()); // 16.16 samplerate
    mp4a.extend_from_slice(&esds_box(config));

    let mut body = 1u32.to_be_bytes().to_vec(); // entry_count
    body.extend_from_slice(&boxed(b"mp4a", &mp4a));
    full_box(b"stsd", 0, 0, &body)
}

/// Four-character codes of the sample entry and its configuration box.
pub(super) fn sample_entry_boxes(codec: Codec) -> (&'static [u8; 4], &'static [u8; 4]) {
    match codec {
        Codec::H264 => (b"avc1", b"avcC"),
        Codec::Hevc => (b"hvc1", b"hvcC"),
        Codec::Av1 => (b"av01", b"av1C"),
    }
}

/// `colr` of type `nclx` (ISO/IEC 14496-12 §12.1.5): BT.709 primaries,
/// transfer and matrix with limited range. Both colour converters of the app
/// (video processor and CPU) produce exactly that, whatever encodes it, and
/// players need not guess.
fn colr_box() -> Vec<u8> {
    const BT709: u16 = 1;
    let mut body = b"nclx".to_vec();
    for code in [BT709, BT709, BT709] {
        body.extend_from_slice(&code.to_be_bytes()); // primaries, transfer, matrix
    }
    body.push(0); // full_range_flag 0, then 7 reserved bits
    boxed(b"colr", &body)
}

pub(super) fn stsd_box(codec: Codec, config_record: &[u8], width: u16, height: u16) -> Vec<u8> {
    let (entry_type, config_type) = sample_entry_boxes(codec);
    // VisualSampleEntry (ISO/IEC 14496-12 §12.1.3), 78 bytes before child boxes.
    let mut avc1 = vec![0u8; 6]; // reserved
    avc1.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
    avc1.extend_from_slice(&[0; 16]); // pre_defined + reserved
    avc1.extend_from_slice(&width.to_be_bytes());
    avc1.extend_from_slice(&height.to_be_bytes());
    avc1.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // horizresolution 72 dpi
    avc1.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // vertresolution 72 dpi
    avc1.extend_from_slice(&0u32.to_be_bytes()); // reserved
    avc1.extend_from_slice(&1u16.to_be_bytes()); // frame_count
    avc1.extend_from_slice(&[0; 32]); // compressorname
    avc1.extend_from_slice(&0x0018u16.to_be_bytes()); // depth
    avc1.extend_from_slice(&(-1i16).to_be_bytes()); // pre_defined
    avc1.extend_from_slice(&boxed(config_type, config_record));
    avc1.extend_from_slice(&colr_box());

    let mut body = 1u32.to_be_bytes().to_vec(); // entry_count
    body.extend_from_slice(&boxed(entry_type, &avc1));
    full_box(b"stsd", 0, 0, &body)
}

pub(super) fn stts_box(deltas: &[u32]) -> Vec<u8> {
    // Run-length encoded (sample_count, sample_delta).
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for &delta in deltas {
        match runs.last_mut() {
            Some((count, value)) if *value == delta => *count += 1,
            _ => runs.push((1, delta)),
        }
    }
    let mut body = count_u32(runs.len()).to_be_bytes().to_vec();
    for (count, delta) in runs {
        body.extend_from_slice(&count.to_be_bytes());
        body.extend_from_slice(&delta.to_be_bytes());
    }
    full_box(b"stts", 0, 0, &body)
}

pub(super) fn stss_box(samples: &[SampleRecord]) -> Vec<u8> {
    // 1-based numbers of the sync samples.
    let syncs: Vec<u32> = samples
        .iter()
        .enumerate()
        .filter(|(_, s)| s.sync)
        .map(|(i, _)| count_u32(i + 1))
        .collect();
    let mut body = count_u32(syncs.len()).to_be_bytes().to_vec();
    push_u32s(&mut body, &syncs);
    full_box(b"stss", 0, 0, &body)
}

pub(super) fn stsc_box(chunks: &[ChunkRecord]) -> Vec<u8> {
    // Run-length encoded (first_chunk, samples_per_chunk, sample_description_index).
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for (i, chunk) in chunks.iter().enumerate() {
        if runs
            .last()
            .is_none_or(|(_, per_chunk)| *per_chunk != chunk.samples)
        {
            runs.push((count_u32(i + 1), chunk.samples));
        }
    }
    let mut body = count_u32(runs.len()).to_be_bytes().to_vec();
    for (first_chunk, per_chunk) in runs {
        body.extend_from_slice(&first_chunk.to_be_bytes());
        body.extend_from_slice(&per_chunk.to_be_bytes());
        body.extend_from_slice(&1u32.to_be_bytes()); // sample_description_index
    }
    full_box(b"stsc", 0, 0, &body)
}

pub(super) fn stsz_box(samples: &[SampleRecord]) -> Vec<u8> {
    let mut body = 0u32.to_be_bytes().to_vec(); // sample_size: 0 = per-sample table
    body.extend_from_slice(&count_u32(samples.len()).to_be_bytes());
    for sample in samples {
        body.extend_from_slice(&sample.size.to_be_bytes());
    }
    full_box(b"stsz", 0, 0, &body)
}

/// `stco` when every chunk offset fits in 32 bits, `co64` otherwise.
pub(super) fn chunk_offset_box(chunks: &[ChunkRecord]) -> Vec<u8> {
    let last_offset = chunks.last().map_or(0, |c| c.offset);
    let mut body = count_u32(chunks.len()).to_be_bytes().to_vec();
    if last_offset <= u64::from(u32::MAX) {
        for chunk in chunks {
            // Checked: every offset is <= last_offset <= u32::MAX.
            body.extend_from_slice(&u32::try_from(chunk.offset).unwrap_or(0).to_be_bytes());
        }
        full_box(b"stco", 0, 0, &body)
    } else {
        for chunk in chunks {
            body.extend_from_slice(&chunk.offset.to_be_bytes());
        }
        full_box(b"co64", 0, 0, &body)
    }
}
