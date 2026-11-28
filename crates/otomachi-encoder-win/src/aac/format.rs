//! PCM conversion, exact frame timing and the AudioSpecificConfig.

use std::time::Duration;

use otomachi_common::OtomachiError;

use super::*;

/// Sampling frequencies with their ISO/IEC 14496-3 index.
pub(super) const FREQUENCY_INDEX: [(u32, u8); 13] = [
    (96_000, 0),
    (88_200, 1),
    (64_000, 2),
    (48_000, 3),
    (44_100, 4),
    (32_000, 5),
    (24_000, 6),
    (22_050, 7),
    (16_000, 8),
    (12_000, 9),
    (11_025, 10),
    (8_000, 11),
    (7_350, 12),
];

/// Converts one float sample to 16-bit PCM, clamping to the nominal range.
#[must_use]
pub fn f32_to_i16(sample: f32) -> i16 {
    // After the clamp the value is within ±32767, so the cast cannot overflow.
    (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

/// Presentation time of AAC frame `index`, in nanoseconds (exact integer math).
#[must_use]
pub fn frame_pts(base_ns: i64, index: u64, sample_rate: u32) -> i64 {
    let samples = i128::from(index) * AAC_FRAME_SAMPLES as i128;
    let offset = samples * 1_000_000_000 / i128::from(sample_rate.max(1));
    i64::try_from(i128::from(base_ns) + offset).unwrap_or(i64::MAX)
}

/// Time of `samples` samples per channel at `sample_rate`, in nanoseconds.
#[must_use]
pub fn samples_to_ns(samples: u64, sample_rate: u32) -> i64 {
    let ns = i128::from(samples) * 1_000_000_000 / i128::from(sample_rate.max(1));
    i64::try_from(ns).unwrap_or(i64::MAX)
}

/// Duration of one AAC frame (1024 samples), in nanoseconds.
#[must_use]
pub fn frame_duration(sample_rate: u32) -> Duration {
    let nanos = AAC_FRAME_SAMPLES as u64 * 1_000_000_000 / u64::from(sample_rate.max(1));
    Duration::from_nanos(nanos)
}

/// AudioSpecificConfig of AAC-LC (2 bytes, no GASpecificConfig extension).
///
/// `audioObjectType` (5 bits) = 2, `samplingFrequencyIndex` (4 bits),
/// `channelConfiguration` (4 bits), then 3 zero bits.
///
/// # Errors
/// `Unsupported` for a sampling rate outside the MPEG-4 table or a channel
/// count outside 1..=7.
pub fn aac_lc_asc(sample_rate: u32, channels: u16) -> Result<Vec<u8>, OtomachiError> {
    let (_, index) = FREQUENCY_INDEX
        .iter()
        .find(|(rate, _)| *rate == sample_rate)
        .copied()
        .ok_or_else(|| OtomachiError::Unsupported(format!("no AAC index for {sample_rate} Hz")))?;
    if !(1..=7).contains(&channels) {
        return Err(OtomachiError::Unsupported(format!(
            "no AAC config for {channels} channels"
        )));
    }
    let channel = u8::try_from(channels).unwrap_or(0);
    Ok(vec![
        (2 << 3) | (index >> 1),
        ((index & 1) << 7) | (channel << 3),
    ])
}
