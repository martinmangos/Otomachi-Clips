//! HEVC (H.265) helpers: Annex-B -> length-prefixed samples and the `hvcC`
//! configuration record (ISO/IEC 14496-15 section 8.3.3).
//!
//! Like [`crate::annexb`] for H.264: VPS/SPS/PPS/AUD are removed from the
//! samples and live only in `hvcC`.

use otomachi_common::OtomachiError;

use crate::annexb::{BitReader, push_len_prefixed, split_nal_units, unescape_rbsp};

const NAL_VPS: u8 = 32;
const NAL_SPS: u8 = 33;
const NAL_PPS: u8 = 34;
const NAL_AUD: u8 = 35;

/// `nal_unit_type` of an HEVC NAL unit (payload must hold the 2-byte header).
fn hevc_nal_type(nal: &[u8]) -> u8 {
    (nal[0] >> 1) & 0x3f
}

/// Converts one Annex-B access unit into an HEVC sample (4-byte lengths),
/// dropping VPS, SPS, PPS and AUD NAL units.
///
/// # Errors
/// `OtomachiError::Media` if there are no NAL units or no video NAL units.
pub fn annexb_to_hvcc(access_unit: &[u8]) -> Result<Vec<u8>, OtomachiError> {
    let nals = split_nal_units(access_unit);
    if nals.is_empty() {
        return Err(OtomachiError::Media(
            "access unit contains no Annex-B NAL units".into(),
        ));
    }
    let mut out = Vec::with_capacity(access_unit.len());
    for nal in nals {
        if nal.len() < 2 || matches!(hevc_nal_type(nal), NAL_VPS..=NAL_AUD) {
            continue;
        }
        let len = u32::try_from(nal.len())
            .map_err(|_| OtomachiError::Media("NAL unit too large".into()))?;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(nal);
    }
    if out.is_empty() {
        return Err(OtomachiError::Media(
            "access unit has no video NAL units".into(),
        ));
    }
    Ok(out)
}

/// Fields of the SPS needed by `hvcC`.
struct SpsInfo {
    /// `sps_max_sub_layers_minus1`.
    max_sub_layers_minus1: u8,
    temporal_id_nesting: bool,
    /// `general_profile_space | general_tier_flag | general_profile_idc`.
    profile_byte: u8,
    compat_flags: [u8; 4],
    constraint_flags: [u8; 6],
    level_idc: u8,
    chroma_format_idc: u8,
    bit_depth_luma_minus8: u8,
    bit_depth_chroma_minus8: u8,
}

fn parse_sps(sps: &[u8]) -> Result<SpsInfo, OtomachiError> {
    let malformed = || OtomachiError::Media("malformed HEVC SPS".into());
    // Two-byte NAL header, then the RBSP (emulation prevention removed).
    let rbsp = unescape_rbsp(sps.get(2..).ok_or_else(malformed)?);
    // 1 byte (vps id, sub layers, nesting) + 12 bytes of general profile_tier_level.
    if rbsp.len() < 13 {
        return Err(malformed());
    }
    let max_sub_layers_minus1 = (rbsp[0] >> 1) & 0x07;
    let mut info = SpsInfo {
        max_sub_layers_minus1,
        temporal_id_nesting: rbsp[0] & 1 == 1,
        profile_byte: rbsp[1],
        compat_flags: rbsp[2..6].try_into().map_err(|_| malformed())?,
        constraint_flags: rbsp[6..12].try_into().map_err(|_| malformed())?,
        level_idc: rbsp[12],
        chroma_format_idc: 0,
        bit_depth_luma_minus8: 0,
        bit_depth_chroma_minus8: 0,
    };

    let mut bits = BitReader::new(&rbsp[13..]);
    // Sub-layer profile/level presence flags, then skip their payloads.
    let mut present = Vec::new();
    for _ in 0..max_sub_layers_minus1 {
        let profile = bits.bit().ok_or_else(malformed)? == 1;
        let level = bits.bit().ok_or_else(malformed)? == 1;
        present.push((profile, level));
    }
    if max_sub_layers_minus1 > 0 {
        for _ in max_sub_layers_minus1..8 {
            bits.bits(2).ok_or_else(malformed)?; // reserved_zero_2bits
        }
    }
    for (profile, level) in present {
        if profile {
            // 88 bits of sub_layer profile.
            for n in [32, 32, 24] {
                bits.bits(n).ok_or_else(malformed)?;
            }
        }
        if level {
            bits.bits(8).ok_or_else(malformed)?;
        }
    }

    let _sps_id = bits.ue().ok_or_else(malformed)?;
    let chroma = bits.ue().ok_or_else(malformed)?;
    if chroma > 3 {
        return Err(malformed());
    }
    if chroma == 3 {
        bits.bit().ok_or_else(malformed)?; // separate_colour_plane_flag
    }
    bits.ue().ok_or_else(malformed)?; // pic_width_in_luma_samples
    bits.ue().ok_or_else(malformed)?; // pic_height_in_luma_samples
    if bits.bit().ok_or_else(malformed)? == 1 {
        for _ in 0..4 {
            bits.ue().ok_or_else(malformed)?; // conformance window offsets
        }
    }
    let luma = bits.ue().ok_or_else(malformed)?;
    let chroma_depth = bits.ue().ok_or_else(malformed)?;
    if luma > 7 || chroma_depth > 7 {
        return Err(malformed());
    }
    // All values are range-checked above, so the narrowing casts are exact.
    info.chroma_format_idc = chroma as u8;
    info.bit_depth_luma_minus8 = luma as u8;
    info.bit_depth_chroma_minus8 = chroma_depth as u8;
    Ok(info)
}

/// Builds the `hvcC` box payload from an Annex-B codec configuration holding
/// at least one VPS, SPS and PPS. `lengthSizeMinusOne` is 3, matching
/// [`annexb_to_hvcc`]; every array has `array_completeness = 1`.
///
/// # Errors
/// `OtomachiError::Media` if a parameter set is missing or the SPS is malformed.
pub fn build_hvcc(codec_config: &[u8]) -> Result<Vec<u8>, OtomachiError> {
    let nals = split_nal_units(codec_config);
    let of = |ty: u8| -> Vec<&[u8]> {
        nals.iter()
            .copied()
            .filter(|n| n.len() >= 2 && hevc_nal_type(n) == ty)
            .collect()
    };
    let (vps, sps, pps) = (of(NAL_VPS), of(NAL_SPS), of(NAL_PPS));
    for (set, name) in [(&vps, "VPS"), (&sps, "SPS"), (&pps, "PPS")] {
        if set.is_empty() {
            return Err(OtomachiError::Media(format!("codec config has no {name}")));
        }
    }
    let info = parse_sps(sps[0])?;

    let mut out = vec![1, info.profile_byte];
    out.extend_from_slice(&info.compat_flags);
    out.extend_from_slice(&info.constraint_flags);
    out.push(info.level_idc);
    out.extend_from_slice(&[0xF0, 0x00]); // min_spatial_segmentation_idc = 0
    out.push(0xFC); // parallelismType = 0 (unknown)
    out.push(0xFC | info.chroma_format_idc);
    out.push(0xF8 | info.bit_depth_luma_minus8);
    out.push(0xF8 | info.bit_depth_chroma_minus8);
    out.extend_from_slice(&[0, 0]); // avgFrameRate = 0 (unspecified)
    // constantFrameRate 0 | numTemporalLayers | temporalIdNested | lengthSizeMinusOne 3
    out.push(
        ((info.max_sub_layers_minus1 + 1) << 3) | (u8::from(info.temporal_id_nesting) << 2) | 3,
    );
    out.push(3); // numOfArrays
    for (ty, set) in [(NAL_VPS, &vps), (NAL_SPS, &sps), (NAL_PPS, &pps)] {
        out.push(0x80 | ty); // array_completeness = 1
        let count = u16::try_from(set.len())
            .map_err(|_| OtomachiError::Media("too many parameter sets".into()))?;
        out.extend_from_slice(&count.to_be_bytes());
        for nal in set {
            push_len_prefixed(&mut out, nal)?;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// VPS/SPS/PPS produced by the NVIDIA HEVC encoder MFT (720p, Main, level 3.1).
    const VPS: [u8; 23] = [
        0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00,
        0x03, 0x00, 0x00, 0x03, 0x00, 0x5d, 0xac, 0x09,
    ];
    const SPS: [u8; 47] = [
        0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00,
        0x03, 0x00, 0x5d, 0xa0, 0x02, 0x80, 0x80, 0x2e, 0x1f, 0x13, 0x96, 0xb4, 0xa4, 0x21, 0x19,
        0x2e, 0x30, 0x10, 0x10, 0x00, 0x00, 0x03, 0x00, 0x10, 0x00, 0x00, 0x03, 0x01, 0xe0, 0x80,
        0x00, 0x00,
    ];
    const PPS: [u8; 7] = [0x44, 0x01, 0xc0, 0xf7, 0xc0, 0xcc, 0x90];

    fn annexb(nals: &[&[u8]]) -> Vec<u8> {
        nals.iter()
            .flat_map(|n| [&[0, 0, 0, 1][..], n].concat())
            .collect()
    }

    #[test]
    fn hvcc_from_real_nvidia_parameter_sets() {
        // The SPS constant carries two trailing zero bytes (stripped by the splitter).
        let hvcc = build_hvcc(&annexb(&[&VPS, &SPS[..45], &PPS])).unwrap();
        let mut expected = vec![
            1,    // configurationVersion
            0x01, // profile_space 0, tier 0, profile_idc 1 (Main)
            0x60, 0, 0, 0, // compatibility flags (profiles 1 and 2)
            0x90, 0, 0, 0, 0, 0,    // progressive + frame_only, rest 0
            0x5d, // level 3.1
            0xF0, 0x00, // min_spatial_segmentation_idc 0
            0xFC, // parallelismType 0
            0xFD, // chroma_format_idc 1 (4:2:0)
            0xF8, // 8-bit luma
            0xF8, // 8-bit chroma
            0, 0,    // avgFrameRate
            0x0F, // 1 temporal layer, nested, lengthSizeMinusOne 3
            3,    // numOfArrays
        ];
        for (ty, nal) in [(32u8, &VPS[..]), (33, &SPS[..45]), (34, &PPS[..])] {
            expected.extend_from_slice(&[0x80 | ty, 0, 1, 0, nal.len() as u8]);
            expected.extend_from_slice(nal);
        }
        assert_eq!(hvcc, expected);
    }

    #[test]
    fn hvcc_requires_all_parameter_sets() {
        assert!(build_hvcc(&annexb(&[&SPS[..45], &PPS])).is_err()); // no VPS
        assert!(build_hvcc(&annexb(&[&VPS, &PPS])).is_err()); // no SPS
        assert!(build_hvcc(&annexb(&[&VPS, &SPS[..45]])).is_err()); // no PPS
        assert!(build_hvcc(&annexb(&[&VPS, &[0x42, 0x01, 0x01], &PPS])).is_err()); // truncated SPS
    }

    #[test]
    fn sample_drops_parameter_sets_and_aud() {
        let idr = [0x26, 0x01, 0xAF, 0x08];
        let trail = [0x02, 0x01, 0xD0];
        let au = annexb(&[&[0x46, 0x01, 0x50], &VPS, &SPS[..45], &PPS, &idr, &trail]);
        let sample = annexb_to_hvcc(&au).unwrap();
        let mut expected = vec![0, 0, 0, 4];
        expected.extend_from_slice(&idr);
        expected.extend_from_slice(&[0, 0, 0, 3]);
        expected.extend_from_slice(&trail);
        assert_eq!(sample, expected);
        assert!(annexb_to_hvcc(&annexb(&[&VPS, &PPS])).is_err());
        assert!(annexb_to_hvcc(&[1, 2, 3]).is_err());
    }
}
