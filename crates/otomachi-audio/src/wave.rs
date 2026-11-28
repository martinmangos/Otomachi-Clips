//! WAVE format handling and conversion to `f32`.
//!
//! Everything here is pure (no COM calls, except reading a format structure
//! through a pointer), so it is unit-tested on any Windows host.

use otomachi_common::OtomachiError;
use windows::Win32::Media::Audio::{WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0};
use windows::Win32::Media::KernelStreaming::KSDATAFORMAT_SUBTYPE_PCM;
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;

use crate::AudioFormat;

const WAVE_FORMAT_PCM: u16 = 0x0001;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
/// `sizeof(WAVEFORMATEXTENSIBLE) - sizeof(WAVEFORMATEX)`: size of the extension.
const EXTENSIBLE_CB_SIZE: u16 = 22;
/// `SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT`.
const SPEAKER_STEREO_MASK: u32 = 0x3;

/// Sampling rate requested in shared mode (WASAPI converts if the mix differs).
pub(crate) const REQUESTED_SAMPLE_RATE: u32 = 48_000;
/// Channel count requested in shared mode.
pub(crate) const REQUESTED_CHANNELS: u16 = 2;

/// Sample representation in the WASAPI buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SampleKind {
    /// IEEE 754 32-bit float.
    F32,
    /// 16-bit signed PCM.
    I16,
    /// 32-bit signed PCM container (may carry 24 valid bits, left-justified).
    I32,
}

impl SampleKind {
    /// Bytes per sample in the buffer.
    pub(crate) const fn bytes(self) -> usize {
        match self {
            Self::I16 => 2,
            Self::F32 | Self::I32 => 4,
        }
    }
}

/// Negotiated stream format: public description plus the buffer sample kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StreamFormat {
    pub(crate) format: AudioFormat,
    pub(crate) kind: SampleKind,
}

/// Classifies a format by tag, container bits and (if extensible) sub-format.
///
/// Only float32 and PCM 16/32-bit are supported; anything else is
/// `OtomachiError::Unsupported`.
pub(crate) fn classify(
    format_tag: u16,
    subformat: Option<windows::core::GUID>,
    bits_per_sample: u16,
) -> Result<SampleKind, OtomachiError> {
    let is_float = format_tag == WAVE_FORMAT_IEEE_FLOAT
        || (format_tag == WAVE_FORMAT_EXTENSIBLE
            && subformat == Some(KSDATAFORMAT_SUBTYPE_IEEE_FLOAT));
    let is_pcm = format_tag == WAVE_FORMAT_PCM
        || (format_tag == WAVE_FORMAT_EXTENSIBLE && subformat == Some(KSDATAFORMAT_SUBTYPE_PCM));
    match (is_float, is_pcm, bits_per_sample) {
        (true, _, 32) => Ok(SampleKind::F32),
        (_, true, 16) => Ok(SampleKind::I16),
        // 24 valid bits in a 32-bit container are left-justified: /2^31 is correct.
        (_, true, 32) => Ok(SampleKind::I32),
        _ => Err(OtomachiError::Unsupported(format!(
            "audio sample format tag={format_tag:#06x} bits={bits_per_sample} not supported"
        ))),
    }
}

/// Reads the format returned by `IAudioClient::GetMixFormat`.
///
/// # Safety
///
/// `format` must point to a valid `WAVEFORMATEX`. If its tag is
/// `WAVE_FORMAT_EXTENSIBLE` and `cbSize >= 22`, it must point to a complete
/// `WAVEFORMATEXTENSIBLE`, as WASAPI guarantees for mix formats.
pub(crate) unsafe fn read_mix_format(
    format: *const WAVEFORMATEX,
) -> Result<StreamFormat, OtomachiError> {
    // SAFETY: the caller guarantees a valid WAVEFORMATEX; copying the whole
    // `packed(1)` structure never creates an unaligned reference.
    let header = unsafe { std::ptr::read_unaligned(format) };
    let (tag, channels, sample_rate, bits, cb_size) = (
        header.wFormatTag,
        header.nChannels,
        header.nSamplesPerSec,
        header.wBitsPerSample,
        header.cbSize,
    );
    let subformat = if tag == WAVE_FORMAT_EXTENSIBLE && cb_size >= EXTENSIBLE_CB_SIZE {
        // SAFETY: the caller guarantees a full WAVEFORMATEXTENSIBLE behind this pointer.
        Some(unsafe { (*format.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat })
    } else {
        None
    };
    if channels == 0 || sample_rate == 0 {
        return Err(OtomachiError::Unsupported(format!(
            "invalid mix format: {channels} channels at {sample_rate} Hz"
        )));
    }
    let kind = classify(tag, subformat, bits)?;
    Ok(StreamFormat {
        format: AudioFormat {
            sample_rate,
            channels,
        },
        kind,
    })
}

/// Builds the format requested in shared mode: `f32`, 48 kHz, stereo.
pub(crate) fn requested_float_format() -> WAVEFORMATEXTENSIBLE {
    let block_align = REQUESTED_CHANNELS * 4;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE,
            nChannels: REQUESTED_CHANNELS,
            nSamplesPerSec: REQUESTED_SAMPLE_RATE,
            nAvgBytesPerSec: REQUESTED_SAMPLE_RATE * u32::from(block_align),
            nBlockAlign: block_align,
            wBitsPerSample: 32,
            cbSize: EXTENSIBLE_CB_SIZE,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: 32,
        },
        dwChannelMask: SPEAKER_STEREO_MASK,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

/// Converts raw little-endian interleaved samples to `f32` in `[-1, 1]`.
///
/// Trailing bytes that do not form a whole sample are ignored.
pub(crate) fn convert_samples(kind: SampleKind, bytes: &[u8]) -> Vec<f32> {
    match kind {
        SampleKind::F32 => bytes
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect(),
        SampleKind::I16 => bytes
            .chunks_exact(2)
            .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0)
            .collect(),
        SampleKind::I32 => bytes
            .chunks_exact(4)
            .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0)
            .collect(),
    }
}

/// Converts the QPC position from `GetBuffer` (100 ns units) to nanoseconds.
pub(crate) fn qpc_100ns_to_ns(qpc_100ns: u64) -> i64 {
    i64::try_from(qpc_100ns)
        .unwrap_or(i64::MAX)
        .saturating_mul(100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_accepts_float32_and_pcm() {
        assert_eq!(
            classify(WAVE_FORMAT_IEEE_FLOAT, None, 32).unwrap(),
            SampleKind::F32
        );
        assert_eq!(
            classify(
                WAVE_FORMAT_EXTENSIBLE,
                Some(KSDATAFORMAT_SUBTYPE_IEEE_FLOAT),
                32
            )
            .unwrap(),
            SampleKind::F32
        );
        assert_eq!(
            classify(WAVE_FORMAT_PCM, None, 16).unwrap(),
            SampleKind::I16
        );
        assert_eq!(
            classify(WAVE_FORMAT_EXTENSIBLE, Some(KSDATAFORMAT_SUBTYPE_PCM), 16).unwrap(),
            SampleKind::I16
        );
        assert_eq!(
            classify(WAVE_FORMAT_PCM, None, 32).unwrap(),
            SampleKind::I32
        );
        // 24 valid bits in a 32-bit container.
        assert_eq!(
            classify(WAVE_FORMAT_EXTENSIBLE, Some(KSDATAFORMAT_SUBTYPE_PCM), 32).unwrap(),
            SampleKind::I32
        );
    }

    #[test]
    fn classify_rejects_unsupported_formats() {
        // Packed 24-bit PCM.
        assert!(classify(WAVE_FORMAT_PCM, None, 24).is_err());
        // Float with a non-32-bit container.
        assert!(classify(WAVE_FORMAT_IEEE_FLOAT, None, 64).is_err());
        // Extensible with an unknown sub-format.
        assert!(classify(WAVE_FORMAT_EXTENSIBLE, None, 32).is_err());
        assert!(matches!(
            classify(WAVE_FORMAT_PCM, None, 8),
            Err(OtomachiError::Unsupported(_))
        ));
    }

    #[test]
    fn requested_format_is_f32_48k_stereo() {
        let f = requested_float_format();
        // Copy packed fields into locals before asserting (no references to packed fields).
        let tag = f.Format.wFormatTag;
        let channels = f.Format.nChannels;
        let rate = f.Format.nSamplesPerSec;
        let block_align = f.Format.nBlockAlign;
        let avg = f.Format.nAvgBytesPerSec;
        let bits = f.Format.wBitsPerSample;
        let cb = f.Format.cbSize;
        let mask = f.dwChannelMask;
        let sub = f.SubFormat;
        // SAFETY: `Samples` is a union; `wValidBitsPerSample` is the field written by the constructor.
        let valid = unsafe { f.Samples.wValidBitsPerSample };
        assert_eq!(tag, WAVE_FORMAT_EXTENSIBLE);
        assert_eq!(channels, 2);
        assert_eq!(rate, 48_000);
        assert_eq!(block_align, 8);
        assert_eq!(avg, 384_000);
        assert_eq!(bits, 32);
        assert_eq!(valid, 32);
        assert_eq!(cb, 22);
        assert_eq!(mask, 0x3);
        assert_eq!(sub, KSDATAFORMAT_SUBTYPE_IEEE_FLOAT);
    }

    #[test]
    fn read_mix_format_reads_extensible_float() {
        let f = requested_float_format();
        // SAFETY: `f` is a complete WAVEFORMATEXTENSIBLE and outlives the call.
        let parsed = unsafe { read_mix_format(std::ptr::addr_of!(f.Format)) }.unwrap();
        assert_eq!(
            parsed,
            StreamFormat {
                format: AudioFormat {
                    sample_rate: 48_000,
                    channels: 2
                },
                kind: SampleKind::F32,
            }
        );
    }

    #[test]
    fn convert_f32_is_identity() {
        let values = [0.25_f32, -0.5, 1.0];
        let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(convert_samples(SampleKind::F32, &bytes), values);
    }

    #[test]
    fn convert_i16_scales_to_unit_range() {
        let bytes: Vec<u8> = [i16::MIN, 0, 16_384, i16::MAX]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let out = convert_samples(SampleKind::I16, &bytes);
        assert_eq!(out.len(), 4);
        assert!((out[0] + 1.0).abs() < 1e-6);
        assert_eq!(out[1], 0.0);
        assert!((out[2] - 0.5).abs() < 1e-6);
        assert!((out[3] - 1.0).abs() < 1e-4);
    }

    #[test]
    fn convert_i32_scales_to_unit_range_and_ignores_partial_tail() {
        let mut bytes: Vec<u8> = [i32::MIN, 1_073_741_824]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        // Partial sample at the end must be ignored.
        bytes.extend_from_slice(&[1, 2]);
        let out = convert_samples(SampleKind::I32, &bytes);
        assert_eq!(out.len(), 2);
        assert!((out[0] + 1.0).abs() < 1e-6);
        assert!((out[1] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn qpc_units_are_converted_to_nanoseconds() {
        // 10_000_000 units of 100 ns = 1 s.
        assert_eq!(qpc_100ns_to_ns(10_000_000), 1_000_000_000);
        assert_eq!(qpc_100ns_to_ns(0), 0);
        assert_eq!(qpc_100ns_to_ns(u64::MAX), i64::MAX);
    }
}
