//! Media Foundation plumbing of the AAC encoder MFT.

use windows::core::GUID;

use super::*;
use crate::mf::{media_type, take_activates, with_sample_bytes};

/// Activates the first "AAC Encoder" MFT that starts. Returns it with its friendly name.
pub(super) fn activate_aac_encoder() -> Result<(IMFTransform, String), OtomachiError> {
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Audio,
        guidSubtype: MFAudioFormat_AAC,
    };
    let mut array: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: out-pointers are valid for the call; the output type info outlives it.
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_AUDIO_ENCODER,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            None,
            Some(&raw const output),
            &mut array,
            &mut count,
        )
    }
    .map_err(|e| enc_err("MFTEnumEx(AAC)", &e))?;
    // SAFETY: the array and count come from the successful call above.
    let activates = unsafe { take_activates(array, count) };

    let mut last_err = None;
    for act in &activates {
        // SAFETY: activating a transform from a valid IMFActivate.
        match unsafe { act.ActivateObject::<IMFTransform>() } {
            Ok(t) => {
                let name = allocated_string(act, &MFT_FRIENDLY_NAME_Attribute)
                    .unwrap_or_else(|| "AAC Encoder".into());
                return Ok((t, name));
            }
            Err(e) => last_err = Some(enc_err("ActivateObject(AAC)", &e)),
        }
    }
    Err(last_err
        .unwrap_or_else(|| OtomachiError::Unsupported("no AAC encoder MFT available".into())))
}

/// Audio media type of `subtype` with the given sample layout.
fn audio_type(
    subtype: GUID,
    sample_rate: u32,
    channels: u16,
    bits: u32,
    extra: &[(GUID, u32)],
) -> Result<IMFMediaType, OtomachiError> {
    let mut numbers = vec![
        (MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate),
        (MF_MT_AUDIO_NUM_CHANNELS, u32::from(channels)),
        (MF_MT_AUDIO_BITS_PER_SAMPLE, bits),
    ];
    numbers.extend_from_slice(extra);
    media_type(
        &[
            (MF_MT_MAJOR_TYPE, MFMediaType_Audio),
            (MF_MT_SUBTYPE, subtype),
        ],
        &numbers,
        &[],
    )
    .map_err(|e| enc_err("configuring an AAC media type", &e))
}

pub(super) fn output_type(
    sample_rate: u32,
    channels: u16,
    bitrate: u32,
) -> Result<IMFMediaType, OtomachiError> {
    audio_type(
        MFAudioFormat_AAC,
        sample_rate,
        channels,
        16,
        &[
            (MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bitrate / 8),
            // Raw AAC, no ADTS.
            (MF_MT_AAC_PAYLOAD_TYPE, 0),
            (
                MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION,
                AAC_PROFILE_LEVEL_LC_L2,
            ),
        ],
    )
}

/// Sets the PCM input type; the output type must already be set.
pub(super) fn set_input(
    transform: &IMFTransform,
    float: bool,
    sample_rate: u32,
    channels: u16,
) -> Result<(), OtomachiError> {
    let (subtype, bits) = if float {
        (MFAudioFormat_Float, 32u32)
    } else {
        (MFAudioFormat_PCM, 16u32)
    };
    let block_align = u32::from(channels) * bits / 8;
    let input = audio_type(
        subtype,
        sample_rate,
        channels,
        bits,
        &[
            (MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align),
            (MF_MT_AUDIO_AVG_BYTES_PER_SECOND, sample_rate * block_align),
        ],
    )?;
    // SAFETY: valid media type; stream 0 exists.
    unsafe { transform.SetInputType(0, &input, 0) }.map_err(|e| enc_err("SetInputType(AAC)", &e))
}

/// Reads the ASC from `MF_MT_USER_DATA` (after the 12-byte HEAACWAVEINFO prefix).
pub(super) fn read_asc(
    transform: &IMFTransform,
    sample_rate: u32,
    channels: u16,
) -> Result<Vec<u8>, OtomachiError> {
    // SAFETY: querying the negotiated output type of a configured MFT.
    let ty = unsafe { transform.GetOutputCurrentType(0) }
        .map_err(|e| enc_err("GetOutputCurrentType(AAC)", &e))?;
    match user_data(&ty) {
        Some(b) if b.len() > HEAAC_WAVEINFO_LEN => Ok(b[HEAAC_WAVEINFO_LEN..].to_vec()),
        _ => {
            tracing::warn!("AAC MFT reported no MF_MT_USER_DATA; building AudioSpecificConfig");
            aac_lc_asc(sample_rate, channels)
        }
    }
}

fn user_data(ty: &IMFMediaType) -> Option<Vec<u8>> {
    // SAFETY: size query on a live media type.
    let size = unsafe { ty.GetBlobSize(&MF_MT_USER_DATA) }.ok()?;
    let mut blob = vec![0u8; size as usize];
    // SAFETY: `blob` has exactly the reported size.
    unsafe { ty.GetBlob(&MF_MT_USER_DATA, &mut blob, None) }.ok()?;
    Some(blob)
}

/// An empty output sample of the size the MFT asked for.
pub(super) fn output_sample(size: u32) -> Result<IMFSample, OtomachiError> {
    // SAFETY: allocation has no preconditions.
    let buffer = unsafe { MFCreateMemoryBuffer(size.max(1)) }
        .map_err(|e| enc_err("MFCreateMemoryBuffer(AAC out)", &e))?;
    // SAFETY: as above.
    let sample = unsafe { MFCreateSample() }.map_err(|e| enc_err("MFCreateSample(AAC out)", &e))?;
    // SAFETY: both objects are valid.
    unsafe { sample.AddBuffer(&buffer) }.map_err(|e| enc_err("AddBuffer(AAC out)", &e))?;
    Ok(sample)
}

/// Wraps PCM bytes in a Media Foundation sample with its time and duration (100 ns units).
pub(super) fn input_sample(
    bytes: &[u8],
    time_hns: i64,
    duration_hns: i64,
) -> Result<IMFSample, OtomachiError> {
    let sample = crate::mf::memory_sample(bytes)?;
    crate::mf::set_sample_times(&sample, time_hns, duration_hns)?;
    Ok(sample)
}

/// Copies the bytes of an output sample into an owned Vec.
pub(super) fn sample_bytes(sample: &IMFSample) -> Result<Vec<u8>, OtomachiError> {
    with_sample_bytes(sample, <[u8]>::to_vec)
}
