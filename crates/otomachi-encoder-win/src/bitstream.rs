//! Reading encoder output: keyframes, codec configuration and the framing
//! quirks of specific MFTs.

mod annexb;
mod av1;
#[cfg(test)]
mod tests;

pub(crate) use annexb::{annexb_nals, contains_nal, hevc_nal_type};
pub(crate) use av1::{av1_obus, ivf_prefix_len};

use otomachi_common::Codec;

/// Length of an access unit without the zero bytes after its last NAL unit.
///
/// Constant-bitrate encoders pad quiet frames up to the target rate (Intel Quick
/// Sync: 84 % of a desktop clip, ADR-030). In Annex-B (H.264, HEVC) those are
/// `trailing_zero_8bits`: a NAL unit never ends in a zero byte. AV1 has no such
/// rule, so it is left as it is.
pub(crate) fn len_without_padding(codec: Codec, data: &[u8]) -> usize {
    match codec {
        Codec::H264 | Codec::Hevc => data.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1),
        Codec::Av1 => data.len(),
    }
}

/// Keyframe test on the bitstream, used when the MFT does not set `CleanPoint`.
pub(crate) fn bitstream_is_keyframe(codec: Codec, data: &[u8]) -> bool {
    match codec {
        Codec::H264 => contains_nal(data, 5),
        // IDR_W_RADL, IDR_N_LP, CRA.
        Codec::Hevc => annexb_nals(data)
            .iter()
            .any(|n| n.len() >= 2 && (19..=21).contains(&hevc_nal_type(n))),
        // Encoders repeat the sequence header at every key frame.
        Codec::Av1 => av1_obus(data).iter().any(|(kind, _)| *kind == 1),
    }
}

/// Codec configuration found in-band in a keyframe (fallback when the MFT
/// does not expose `MF_MT_MPEG_SEQUENCE_HEADER`): Annex-B parameter sets for
/// H.264 (7, 8) and HEVC (32, 33, 34), the sequence header OBU for AV1.
pub(crate) fn inband_codec_config(codec: Codec, data: &[u8]) -> Option<Vec<u8>> {
    let cfg = match codec {
        Codec::H264 | Codec::Hevc => {
            let mut out = Vec::new();
            for nal in annexb_nals(data) {
                let ty = if codec == Codec::H264 {
                    nal[0] & 0x1f
                } else if nal.len() >= 2 {
                    hevc_nal_type(nal)
                } else {
                    continue;
                };
                let is_param_set = if codec == Codec::H264 {
                    matches!(ty, 7 | 8)
                } else {
                    matches!(ty, 32..=34)
                };
                if is_param_set {
                    out.extend_from_slice(&[0, 0, 0, 1]);
                    out.extend_from_slice(nal);
                }
            }
            out
        }
        Codec::Av1 => av1_obus(data)
            .into_iter()
            .find(|(kind, _)| *kind == 1)
            .map(|(_, obu)| obu)
            .unwrap_or_default(),
    };
    (!cfg.is_empty()).then_some(cfg)
}

/// Whether `config` describes a whole stream of `codec`: SPS and PPS for H.264,
/// VPS, SPS and PPS for HEVC, the sequence header OBU for AV1. A stream is only
/// published once this holds (ADR-031).
pub(crate) fn config_is_complete(codec: Codec, config: &[u8]) -> bool {
    match codec {
        Codec::H264 => [7, 8].iter().all(|&ty| contains_nal(config, ty)),
        Codec::Hevc => {
            let types: Vec<u8> = annexb_nals(config)
                .iter()
                .map(|n| hevc_nal_type(n))
                .collect();
            [32, 33, 34].iter().all(|ty| types.contains(ty))
        }
        Codec::Av1 => av1_obus(config).iter().any(|(kind, _)| *kind == 1),
    }
}
