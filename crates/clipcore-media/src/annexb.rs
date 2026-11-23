//! Annex-B helpers for H.264: NAL splitting, Annex-B → AVCC sample conversion
//! and construction of the `avcC` configuration record.
//!
//! The encoder emits Annex-B (start-code delimited NAL units, ADR-008). MP4
//! stores samples as length-prefixed NAL units (AVCC) and keeps SPS/PPS only
//! in the `avcC` box, so parameter sets and access unit delimiters are removed
//! from the samples.

use clipcore_common::ClipCoreError;

/// `nal_unit_type` of a sequence parameter set.
const NAL_SPS: u8 = 7;
/// `nal_unit_type` of a picture parameter set.
const NAL_PPS: u8 = 8;
/// `nal_unit_type` of an access unit delimiter.
const NAL_AUD: u8 = 9;
/// Profiles whose SPS carries `chroma_format_idc` and bit depths
/// (ISO/IEC 14496-10 §7.3.2.1.1); `avcC` must then carry the extension.
const HIGH_PROFILES: [u8; 4] = [100, 110, 122, 144];

/// Splits an Annex-B byte stream into NAL unit payloads.
///
/// Each returned slice includes the NAL header byte and excludes the start
/// code. Trailing zero bytes (the leading zero of a 4-byte start code, or
/// `trailing_zero_8bits`) are removed. Bytes before the first start code are
/// ignored. A NAL unit never legitimately ends in `0x00`, so trimming is safe.
#[must_use]
pub fn split_nal_units(data: &[u8]) -> Vec<&[u8]> {
    // Positions of the `00 00 01` start-code prefix and of the first payload byte.
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }

    let mut nals = Vec::with_capacity(starts.len());
    for (k, &(_, begin)) in starts.iter().enumerate() {
        let mut end = starts.get(k + 1).map_or(data.len(), |next| next.0);
        while end > begin && data[end - 1] == 0 {
            end -= 1;
        }
        if end > begin {
            nals.push(&data[begin..end]);
        }
    }
    nals
}

/// `nal_unit_type` of a NAL unit (payload must be non-empty).
#[must_use]
pub fn nal_type(nal: &[u8]) -> u8 {
    nal[0] & 0x1f
}

/// Converts one Annex-B access unit into an AVCC sample: every kept NAL unit
/// is prefixed with its 4-byte big-endian length. SPS, PPS and AUD NAL units
/// are dropped (they live in `avcC` or are not needed in MP4).
///
/// # Errors
/// `ClipCoreError::Media` if the input has no NAL units or all of them are
/// parameter sets / delimiters.
pub fn annexb_to_avcc(access_unit: &[u8]) -> Result<Vec<u8>, ClipCoreError> {
    let nals = split_nal_units(access_unit);
    if nals.is_empty() {
        return Err(ClipCoreError::Media(
            "access unit contains no Annex-B NAL units".into(),
        ));
    }

    let mut out = Vec::with_capacity(access_unit.len());
    for nal in nals {
        if matches!(nal_type(nal), NAL_SPS | NAL_PPS | NAL_AUD) {
            continue;
        }
        let len = u32::try_from(nal.len())
            .map_err(|_| ClipCoreError::Media("NAL unit too large".into()))?;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(nal);
    }
    if out.is_empty() {
        return Err(ClipCoreError::Media(
            "access unit has no video NAL units".into(),
        ));
    }
    Ok(out)
}

/// Builds the `avcC` box payload (ISO/IEC 14496-15 §5.3.3.1) from an Annex-B
/// codec configuration that contains one SPS and one PPS.
///
/// `lengthSizeMinusOne` is 3 (4-byte NAL lengths), matching
/// [`annexb_to_avcc`]. Profile, compatibility flags and level are copied from
/// the SPS. For High-family profiles the chroma/bit-depth extension is parsed
/// from the SPS.
///
/// # Errors
/// `ClipCoreError::Media` if the SPS or PPS is missing or malformed.
pub fn build_avcc(codec_config: &[u8]) -> Result<Vec<u8>, ClipCoreError> {
    let nals = split_nal_units(codec_config);
    let sps = nals
        .iter()
        .copied()
        .find(|n| nal_type(n) == NAL_SPS)
        .ok_or_else(|| ClipCoreError::Media("codec config has no SPS".into()))?;
    let pps = nals
        .iter()
        .copied()
        .find(|n| nal_type(n) == NAL_PPS)
        .ok_or_else(|| ClipCoreError::Media("codec config has no PPS".into()))?;
    if sps.len() < 4 {
        return Err(ClipCoreError::Media("SPS is too short".into()));
    }

    let profile = sps[1];
    let mut out = vec![1, profile, sps[2], sps[3], 0xFF, 0xE1];
    push_len_prefixed(&mut out, sps)?;
    out.push(1); // numOfPictureParameterSets
    push_len_prefixed(&mut out, pps)?;

    if HIGH_PROFILES.contains(&profile) {
        let (chroma_format, luma_depth_minus8, chroma_depth_minus8) = high_profile_fields(sps)?;
        out.push(0xFC | (chroma_format & 0x03));
        out.push(0xF8 | (luma_depth_minus8 & 0x07));
        out.push(0xF8 | (chroma_depth_minus8 & 0x07));
        out.push(0); // numOfSequenceParameterSetExt
    }
    Ok(out)
}

pub(crate) fn push_len_prefixed(out: &mut Vec<u8>, nal: &[u8]) -> Result<(), ClipCoreError> {
    let len = u16::try_from(nal.len())
        .map_err(|_| ClipCoreError::Media("parameter set too large for avcC".into()))?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(nal);
    Ok(())
}

/// Reads `chroma_format_idc`, `bit_depth_luma_minus8` and
/// `bit_depth_chroma_minus8` from a High-profile SPS (header byte included).
fn high_profile_fields(sps: &[u8]) -> Result<(u8, u8, u8), ClipCoreError> {
    let rbsp = unescape_rbsp(&sps[1..]);
    // Skip profile_idc, constraint flags and level_idc.
    let mut bits = BitReader::new(rbsp.get(3..).unwrap_or(&[]));
    let malformed = || ClipCoreError::Media("malformed SPS".into());
    let _seq_parameter_set_id = bits.ue().ok_or_else(malformed)?;
    let chroma_format_idc = bits.ue().ok_or_else(malformed)?;
    if chroma_format_idc == 3 {
        let _separate_colour_plane = bits.bit().ok_or_else(malformed)?;
    }
    let luma = bits.ue().ok_or_else(malformed)?;
    let chroma = bits.ue().ok_or_else(malformed)?;
    if chroma_format_idc > 3 || luma > 7 || chroma > 7 {
        return Err(malformed());
    }
    // All values are range-checked above, so the narrowing casts are exact.
    Ok((chroma_format_idc as u8, luma as u8, chroma as u8))
}

/// Removes emulation-prevention bytes (`00 00 03` → `00 00`).
pub(crate) fn unescape_rbsp(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len());
    let mut zeros = 0usize;
    for &byte in payload {
        if zeros >= 2 && byte == 0x03 {
            zeros = 0;
            continue;
        }
        out.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
    out
}

/// MSB-first bit reader with Exp-Golomb support.
pub(crate) struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BitReader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub(crate) fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.pos / 8)?;
        let value = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Some(u32::from(value))
    }

    /// Reads `n <= 32` bits as an unsigned integer.
    pub(crate) fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0u64;
        for _ in 0..n {
            v = (v << 1) | u64::from(self.bit()?);
        }
        u32::try_from(v).ok()
    }

    /// Unsigned Exp-Golomb code `ue(v)`.
    pub(crate) fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0u32;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        let mut suffix = 0u32;
        for _ in 0..zeros {
            suffix = (suffix << 1) | self.bit()?;
        }
        Some((1u32 << zeros) - 1 + suffix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SPS of a 1920x1080 High-profile stream (profile 100, level 4.0),
    /// including an emulation-prevention byte.
    const SPS_HIGH: [u8; 26] = [
        0x67, 0x64, 0x00, 0x28, 0xAC, 0xD9, 0x40, 0x78, 0x02, 0x27, 0xE5, 0x84, 0x00, 0x00, 0x03,
        0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0xF0, 0x3C, 0x60, 0xC6, 0x58,
    ];
    const PPS: [u8; 4] = [0x68, 0xEE, 0x3C, 0x80];
    /// SPS of a Main-profile stream (profile 77, level 3.0), no extension.
    const SPS_MAIN: [u8; 8] = [0x67, 0x4D, 0x40, 0x1E, 0x9A, 0x66, 0x02, 0x80];

    fn annexb(nals: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for nal in nals {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(nal);
        }
        out
    }

    #[test]
    fn split_handles_3_and_4_byte_start_codes_and_trailing_zeros() {
        let data = [
            0, 0, 0, 1, 0x67, 1, 2, // 4-byte start code
            0, 0, 1, 0x68, 3, // 3-byte start code
            0, 0, 0, 1, 0x65, 9, 0, 0, // IDR with trailing zeros
        ];
        let nals = split_nal_units(&data);
        assert_eq!(
            nals,
            vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 9][..]]
        );
    }

    #[test]
    fn split_ignores_garbage_before_first_start_code() {
        let nals = split_nal_units(&[0xAA, 0xBB, 0, 0, 1, 0x41, 5]);
        assert_eq!(nals, vec![&[0x41, 5][..]]);
        assert!(split_nal_units(&[1, 2, 3]).is_empty());
    }

    #[test]
    fn annexb_to_avcc_drops_parameter_sets_and_aud() {
        let au = annexb(&[&[0x09, 0xF0], &SPS_MAIN, &PPS, &[0x65, 7, 8]]);
        let avcc = annexb_to_avcc(&au).unwrap();
        assert_eq!(avcc, vec![0, 0, 0, 3, 0x65, 7, 8]);
    }

    #[test]
    fn annexb_to_avcc_keeps_multiple_slices_with_lengths() {
        let au = annexb(&[&[0x41, 1, 2], &[0x41, 3]]);
        let avcc = annexb_to_avcc(&au).unwrap();
        assert_eq!(avcc, vec![0, 0, 0, 3, 0x41, 1, 2, 0, 0, 0, 2, 0x41, 3]);
    }

    #[test]
    fn annexb_to_avcc_rejects_non_annexb_and_empty_samples() {
        assert!(annexb_to_avcc(&[1, 2, 3, 4]).is_err());
        assert!(annexb_to_avcc(&annexb(&[&[0x09, 0x10]])).is_err());
    }

    #[test]
    fn avcc_for_main_profile_copies_sps_fields() {
        let config = annexb(&[&SPS_MAIN, &PPS]);
        let avcc = build_avcc(&config).unwrap();
        let mut expected = vec![1, 0x4D, 0x40, 0x1E, 0xFF, 0xE1, 0, 8];
        expected.extend_from_slice(&SPS_MAIN);
        expected.extend_from_slice(&[1, 0, 4]);
        expected.extend_from_slice(&PPS);
        assert_eq!(avcc, expected);
    }

    #[test]
    fn avcc_for_high_profile_includes_chroma_and_bit_depth() {
        let config = annexb(&[&SPS_HIGH, &PPS]);
        let avcc = build_avcc(&config).unwrap();
        // Header (6) + SPS (2 + 26) + PPS (1 + 2 + 4) + extension (4).
        assert_eq!(avcc.len(), 45);
        assert_eq!(&avcc[..6], &[1, 0x64, 0x00, 0x28, 0xFF, 0xE1]);
        assert_eq!(&avcc[6..8], &[0, 26]);
        assert_eq!(&avcc[8..34], &SPS_HIGH);
        assert_eq!(&avcc[34..41], &[1, 0, 4, 0x68, 0xEE, 0x3C, 0x80]);
        // chroma_format_idc = 1 (4:2:0), bit depths 8 bit, no SPS extensions.
        assert_eq!(&avcc[41..], &[0xFD, 0xF8, 0xF8, 0]);
    }

    #[test]
    fn avcc_requires_sps_and_pps() {
        assert!(build_avcc(&annexb(&[&PPS])).is_err());
        assert!(build_avcc(&annexb(&[&SPS_MAIN])).is_err());
        assert!(build_avcc(&annexb(&[&[0x67, 0x42], &PPS])).is_err());
    }

    #[test]
    fn exp_golomb_codes() {
        // 1 -> 0, 010 -> 1, 011 -> 2, 00100 -> 3 ; packed MSB first.
        let data = [0b1010_0110, 0b0100_0000];
        let mut r = BitReader::new(&data);
        assert_eq!(r.ue(), Some(0));
        assert_eq!(r.ue(), Some(1));
        assert_eq!(r.ue(), Some(2));
        assert_eq!(r.ue(), Some(3));
    }

    #[test]
    fn emulation_prevention_bytes_are_removed() {
        assert_eq!(
            unescape_rbsp(&[0, 0, 3, 1, 0, 0, 3, 0, 0, 3]),
            vec![0, 0, 1, 0, 0, 0, 0]
        );
    }
}
