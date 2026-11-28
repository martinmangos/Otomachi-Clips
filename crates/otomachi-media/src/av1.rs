//! AV1 helpers: temporal unit -> MP4 sample and the `av1C` configuration
//! record (AV1-ISOBMFF "AV1 Codec ISO Media File Format Binding").
//!
//! Expected encoder packets (ADR-021, verified with the Intel AV1 MFT only):
//! one temporal unit per packet in the AV1 low-overhead bitstream format (spec
//! section 5.2), i.e. OBUs with `obu_has_size_field = 1` (a last OBU without a
//! size field is tolerated and given one). Any container framing, such as the
//! IVF headers of that MFT, is removed by the encoder. MP4 samples use the same
//! format, minus temporal delimiter OBUs.

use otomachi_common::OtomachiError;

use crate::annexb::BitReader;

const OBU_SEQUENCE_HEADER: u8 = 1;
const OBU_TEMPORAL_DELIMITER: u8 = 2;

/// One OBU located inside a buffer.
struct Obu<'a> {
    kind: u8,
    /// Header bytes (1, or 2 with the extension byte), size field excluded.
    header: &'a [u8],
    payload: &'a [u8],
}

fn leb128(data: &[u8]) -> Option<(u64, usize)> {
    let mut value = 0u64;
    for (i, byte) in data.iter().take(8).enumerate() {
        value |= u64::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            return Some((value, i + 1));
        }
    }
    None
}

fn push_leb128(out: &mut Vec<u8>, mut value: usize) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn parse_obus(data: &[u8]) -> Result<Vec<Obu<'_>>, OtomachiError> {
    let bad = || OtomachiError::Media("malformed AV1 OBU stream".into());
    let mut obus = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        let first = data[pos];
        if first & 0x80 != 0 {
            return Err(bad()); // obu_forbidden_bit
        }
        let header_len = if first & 0x04 != 0 { 2 } else { 1 };
        let header = data.get(pos..pos + header_len).ok_or_else(bad)?;
        let mut cursor = pos + header_len;
        let payload_len = if first & 0x02 != 0 {
            let (len, used) = leb128(&data[cursor..]).ok_or_else(bad)?;
            cursor += used;
            usize::try_from(len).map_err(|_| bad())?
        } else {
            data.len() - cursor // size-less OBU runs to the end
        };
        let payload = data
            .get(cursor..cursor.checked_add(payload_len).ok_or_else(bad)?)
            .ok_or_else(bad)?;
        obus.push(Obu {
            kind: (first >> 3) & 0x0f,
            header,
            payload,
        });
        pos = cursor + payload_len;
    }
    Ok(obus)
}

/// Appends `obu` in low-overhead form (`obu_has_size_field = 1`).
fn push_obu(out: &mut Vec<u8>, obu: &Obu<'_>) {
    out.push(obu.header[0] | 0x02);
    out.extend_from_slice(&obu.header[1..]);
    push_leb128(out, obu.payload.len());
    out.extend_from_slice(obu.payload);
}

/// Converts one temporal unit into an MP4 sample: temporal delimiters are
/// dropped, every OBU gets a size field.
///
/// # Errors
/// `OtomachiError::Media` if the data is not a valid OBU stream or holds
/// nothing but temporal delimiters.
pub fn temporal_unit_to_sample(unit: &[u8]) -> Result<Vec<u8>, OtomachiError> {
    let mut out = Vec::with_capacity(unit.len());
    for obu in parse_obus(unit)? {
        if obu.kind != OBU_TEMPORAL_DELIMITER {
            push_obu(&mut out, &obu);
        }
    }
    if out.is_empty() {
        return Err(OtomachiError::Media("temporal unit has no OBUs".into()));
    }
    Ok(out)
}

/// Returns the sequence header OBU of `data` in low-overhead form, if any.
#[must_use]
pub fn find_sequence_header(data: &[u8]) -> Option<Vec<u8>> {
    let obu = parse_obus(data)
        .ok()?
        .into_iter()
        .find(|o| o.kind == OBU_SEQUENCE_HEADER)?;
    let mut out = Vec::new();
    push_obu(&mut out, &obu);
    Some(out)
}

/// Fields of the sequence header needed by `av1C`.
#[derive(Debug, PartialEq, Eq)]
struct SeqInfo {
    profile: u8,
    level_idx_0: u8,
    tier_0: u8,
    high_bitdepth: bool,
    twelve_bit: bool,
    monochrome: bool,
    subsampling_x: bool,
    subsampling_y: bool,
    chroma_sample_position: u8,
}

fn uvlc(bits: &mut BitReader<'_>) -> Option<u32> {
    let mut zeros = 0u32;
    while bits.bit()? == 0 {
        zeros += 1;
        if zeros >= 32 {
            return Some(u32::MAX);
        }
    }
    Some(bits.bits(zeros)?.wrapping_add((1u32 << zeros) - 1))
}

/// Parses the sequence header OBU payload (AV1 spec section 5.5).
fn parse_sequence_header(payload: &[u8]) -> Option<SeqInfo> {
    let mut b = BitReader::new(payload);
    let profile = b.bits(3)? as u8;
    b.bit()?; // still_picture
    let reduced = b.bit()? == 1;
    let (level_idx_0, tier_0) = if reduced {
        (b.bits(5)? as u8, 0)
    } else {
        operating_points(&mut b)?
    };
    skip_frame_size_and_tools(&mut b, reduced)?;
    let color = color_config(&mut b, profile)?;
    Some(SeqInfo {
        profile,
        level_idx_0,
        tier_0,
        high_bitdepth: color.high_bitdepth,
        twelve_bit: color.twelve_bit,
        monochrome: color.monochrome,
        subsampling_x: color.subsampling_x,
        subsampling_y: color.subsampling_y,
        chroma_sample_position: color.chroma_sample_position,
    })
}

/// `timing_info()` and `decoder_model_info()`: the buffer delay length when
/// the decoder model is present.
fn timing_info(b: &mut BitReader<'_>) -> Option<Option<u32>> {
    if b.bit()? == 0 {
        return Some(None);
    }
    b.bits(32)?; // num_units_in_display_tick
    b.bits(32)?; // time_scale
    if b.bit()? == 1 {
        uvlc(b)?; // num_ticks_per_picture_minus_1
    }
    if b.bit()? == 0 {
        return Some(None);
    }
    let buffer_delay_len = b.bits(5)? + 1;
    b.bits(32)?; // num_units_in_decoding_tick
    b.bits(5)?; // buffer_removal_time_length_minus_1
    b.bits(5)?; // frame_presentation_time_length_minus_1
    Some(Some(buffer_delay_len))
}

/// The operating points of a full header: level and tier of the first one.
fn operating_points(b: &mut BitReader<'_>) -> Option<(u8, u8)> {
    let buffer_delay_len = timing_info(b)?;
    let initial_display_delay_present = b.bit()? == 1;
    let mut first = (0u8, 0u8);
    for i in 0..=b.bits(5)? {
        let point = operating_point(b, buffer_delay_len, initial_display_delay_present)?;
        if i == 0 {
            first = point;
        }
    }
    Some(first)
}

fn operating_point(
    b: &mut BitReader<'_>,
    buffer_delay_len: Option<u32>,
    initial_display_delay_present: bool,
) -> Option<(u8, u8)> {
    b.bits(12)?; // operating_point_idc
    let level = b.bits(5)? as u8;
    let tier = if level > 7 { b.bit()? as u8 } else { 0 };
    if let Some(len) = buffer_delay_len
        && b.bit()? == 1
    {
        b.bits(len)?; // decoder_buffer_delay
        b.bits(len)?; // encoder_buffer_delay
        b.bit()?; // low_delay_mode_flag
    }
    if initial_display_delay_present && b.bit()? == 1 {
        b.bits(4)?; // initial_display_delay_minus_1
    }
    Some((level, tier))
}

/// The frame size, id and coding tool fields, none of which `av1C` needs.
fn skip_frame_size_and_tools(b: &mut BitReader<'_>, reduced: bool) -> Option<()> {
    let width_bits = b.bits(4)? + 1;
    let height_bits = b.bits(4)? + 1;
    b.bits(width_bits)?; // max_frame_width_minus_1
    b.bits(height_bits)?; // max_frame_height_minus_1
    if !reduced && b.bit()? == 1 {
        b.bits(4)?; // delta_frame_id_length_minus_2
        b.bits(3)?; // additional_frame_id_length_minus_1
    }
    b.bits(3)?; // use_128x128_superblock, enable_filter_intra, enable_intra_edge_filter
    if !reduced {
        skip_inter_tools(b)?;
    }
    b.bits(3)?; // enable_superres, enable_cdef, enable_restoration
    Some(())
}

fn skip_inter_tools(b: &mut BitReader<'_>) -> Option<()> {
    b.bits(4)?; // interintra, masked, warped motion, dual filter
    let order_hint = b.bit()? == 1;
    if order_hint {
        b.bits(2)?; // enable_jnt_comp, enable_ref_frame_mvs
    }
    let force_sct = if b.bit()? == 1 { 2 } else { b.bit()? }; // seq_choose_screen_content_tools
    if force_sct > 0 && b.bit()? == 0 {
        b.bit()?; // seq_force_integer_mv (seq_choose_integer_mv == 0)
    }
    if order_hint {
        b.bits(3)?; // order_hint_bits_minus_1
    }
    Some(())
}

/// The part of `color_config()` that `av1C` records.
struct ColorConfig {
    high_bitdepth: bool,
    twelve_bit: bool,
    monochrome: bool,
    subsampling_x: bool,
    subsampling_y: bool,
    chroma_sample_position: u8,
}

fn color_config(b: &mut BitReader<'_>, profile: u8) -> Option<ColorConfig> {
    let high_bitdepth = b.bit()? == 1;
    let twelve_bit = profile == 2 && high_bitdepth && b.bit()? == 1;
    let monochrome = profile != 1 && b.bit()? == 1;
    let (mut primaries, mut transfer, mut matrix) = (2, 2, 2); // unspecified
    if b.bit()? == 1 {
        primaries = b.bits(8)?;
        transfer = b.bits(8)?;
        matrix = b.bits(8)?;
    }
    let (subsampling_x, subsampling_y) = if monochrome {
        b.bit()?; // color_range
        (true, true)
    } else if (primaries, transfer, matrix) == (1, 13, 0) {
        (false, false) // sRGB: 4:4:4
    } else {
        b.bit()?; // color_range
        subsampling(b, profile, twelve_bit)?
    };
    let sampled_4_2_0 = !monochrome && subsampling_x && subsampling_y;
    let chroma_sample_position = if sampled_4_2_0 { b.bits(2)? as u8 } else { 0 };
    Some(ColorConfig {
        high_bitdepth,
        twelve_bit,
        monochrome,
        subsampling_x,
        subsampling_y,
        chroma_sample_position,
    })
}

/// `(subsampling_x, subsampling_y)` of a colour profile.
fn subsampling(b: &mut BitReader<'_>, profile: u8, twelve_bit: bool) -> Option<(bool, bool)> {
    Some(match profile {
        0 => (true, true),
        1 => (false, false),
        _ if twelve_bit => {
            let x = b.bit()? == 1;
            (x, x && b.bit()? == 1)
        }
        _ => (true, false), // 4:2:2
    })
}

/// Builds the `av1C` box payload. `codec_config` holds the sequence header
/// OBU (low-overhead format) or an `av1C` record itself (first byte `0x81`).
///
/// # Errors
/// `OtomachiError::Media` if no valid sequence header is found.
pub fn build_av1c(codec_config: &[u8]) -> Result<Vec<u8>, OtomachiError> {
    let bad = |what: &str| OtomachiError::Media(format!("AV1 codec config: {what}"));
    // 0x81 has the forbidden bit set, so it can never start an OBU.
    let config_obus = if codec_config.first() == Some(&0x81) && codec_config.len() > 4 {
        &codec_config[4..]
    } else {
        codec_config
    };
    let seq = find_sequence_header(config_obus).ok_or_else(|| bad("no sequence header OBU"))?;
    let obu = parse_obus(&seq)?
        .into_iter()
        .next()
        .ok_or_else(|| bad("no sequence header OBU"))?;
    let info =
        parse_sequence_header(obu.payload).ok_or_else(|| bad("truncated sequence header"))?;

    let mut out = vec![
        0x81, // marker = 1, version = 1
        (info.profile << 5) | info.level_idx_0,
        (info.tier_0 << 7)
            | (u8::from(info.high_bitdepth) << 6)
            | (u8::from(info.twelve_bit) << 5)
            | (u8::from(info.monochrome) << 4)
            | (u8::from(info.subsampling_x) << 3)
            | (u8::from(info.subsampling_y) << 2)
            | info.chroma_sample_position,
        0, // no initial_presentation_delay
    ];
    out.extend_from_slice(&seq);
    Ok(out)
}

/// Sequence header OBU written by hand from the spec: profile 0, level
/// idx 8 (4.0) tier 0, 1920x1080, 8-bit 4:2:0, no timing info.
///
/// Bits: seq_profile 000, still 0, reduced 0, timing_info_present 0,
/// initial_display_delay_present 0, op_cnt_minus_1 00000, idc 12x0,
/// level 01000, tier 0, w_bits-1 1010 (11), h_bits-1 1010 (11),
/// max_w-1 (1919) 11 bits 11101111111, max_h-1 (1079) 11 bits 10000110111,
/// frame_id 0, sb128 0, filter_intra 1, intra_edge 1, 4 flags 0000,
/// order_hint 1, jnt 1, ref_mvs 1, choose_sct 1 (=2), choose_int_mv 1,
/// order_hint_bits-1 110, superres 0, cdef 1, restoration 1,
/// high_bitdepth 0, mono 0, color_desc 0, color_range 0, csp 00.
#[cfg(test)]
pub(crate) fn sample_seq_header() -> Vec<u8> {
    let bits = "000 0 0 0 0 00000 000000000000 01000 0 1010 1010 11101111111 10000110111 \
                0 0 1 1 0000 1 1 1 1 1 110 0 1 1 0 0 0 0 00";
    let bits: String = bits.chars().filter(|c| !c.is_whitespace()).collect();
    let mut payload = Vec::new();
    for chunk in bits.as_bytes().chunks(8) {
        let mut byte = 0u8;
        for (i, c) in chunk.iter().enumerate() {
            byte |= u8::from(*c == b'1') << (7 - i);
        }
        payload.push(byte);
    }
    // trailing bits: a 1 then zeros (the string above ends mid-byte)
    let used = bits.len() % 8;
    if used == 0 {
        payload.push(0x80);
    } else {
        let last = payload.last_mut().unwrap();
        *last |= 0x80 >> used;
    }
    let mut obu = vec![(OBU_SEQUENCE_HEADER << 3) | 0x02];
    push_leb128(&mut obu, payload.len());
    obu.extend_from_slice(&payload);
    obu
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hand_written_sequence_header() {
        let obu = sample_seq_header();
        let parsed = parse_obus(&obu).unwrap();
        let info = parse_sequence_header(parsed[0].payload).unwrap();
        assert_eq!(
            info,
            SeqInfo {
                profile: 0,
                level_idx_0: 8,
                tier_0: 0,
                high_bitdepth: false,
                twelve_bit: false,
                monochrome: false,
                subsampling_x: true,
                subsampling_y: true,
                chroma_sample_position: 0,
            }
        );
    }

    #[test]
    fn av1c_layout() {
        let obu = sample_seq_header();
        let av1c = build_av1c(&obu).unwrap();
        // marker/version, profile 0 + level 8, tier 0 / 8-bit / 4:2:0, no delay.
        assert_eq!(&av1c[..4], &[0x81, 0x08, 0x0C, 0x00]);
        assert_eq!(&av1c[4..], &obu[..]);
        // An av1C passed back in is accepted too.
        assert_eq!(build_av1c(&av1c).unwrap(), av1c);
    }

    #[test]
    fn sample_drops_temporal_delimiters_and_adds_sizes() {
        let seq = sample_seq_header();
        let mut unit = vec![0x12, 0x00]; // temporal delimiter with size 0
        unit.extend_from_slice(&seq);
        unit.extend_from_slice(&[0x32, 0x02, 0xAA, 0xBB]); // frame OBU (type 6)
        unit.extend_from_slice(&[0x30, 0xCC, 0xDD]); // size-less frame OBU, runs to the end
        let sample = temporal_unit_to_sample(&unit).unwrap();
        let mut expected = seq;
        expected.extend_from_slice(&[0x32, 0x02, 0xAA, 0xBB, 0x32, 0x02, 0xCC, 0xDD]);
        assert_eq!(sample, expected);
    }

    #[test]
    fn rejects_garbage() {
        assert!(temporal_unit_to_sample(&[0x80, 0x00]).is_err());
        assert!(temporal_unit_to_sample(&[0x12, 0x00]).is_err()); // only a delimiter
        assert!(temporal_unit_to_sample(&[0x32, 0x09, 0x01]).is_err()); // truncated
        assert!(build_av1c(&[0x32, 0x01, 0x00]).is_err()); // no sequence header
    }
}
