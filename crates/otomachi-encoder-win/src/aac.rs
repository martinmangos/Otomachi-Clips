//! AAC-LC encoder on the Media Foundation "AAC Encoder" MFT (ADR-012).
//!
//! The MFT is synchronous: `ProcessInput`, then `ProcessOutput` until
//! `MF_E_TRANSFORM_NEED_MORE_INPUT`. It takes 32-bit float PCM (preferred) or
//! 16-bit PCM; [`AacEncoder::new`] tries float first and falls back to 16-bit.
//!
//! Output is raw AAC-LC (no ADTS, `MF_MT_AAC_PAYLOAD_TYPE = 0`), one frame per
//! 1024 samples per channel.
//!
//! Timestamps: the MFT's own times are not used. The encoder numbers its
//! frames, so frame `k` starts at `base + k * 1024` samples, where `base` is
//! the `pts_ns` of the first non-empty [`AacEncoder::encode`] call. The input
//! must therefore be contiguous: the caller inserts silence for gaps.
//!
//! The AAC encoder delay (one frame, 1024 samples, about 21 ms) is not
//! compensated: the MP4 has no edit list.
//!
//! AudioSpecificConfig (ASC): read from `MF_MT_USER_DATA` on the negotiated
//! output type. That blob starts with the 12-byte fixed part of HEAACWAVEINFO
//! (payload type, profile level, struct type and reserved fields); the ASC
//! follows at byte 12. If the blob is missing, the ASC of AAC-LC is built here.
//! For AAC-LC, 48 kHz stereo, the ASC is `0x11 0x90`.

use std::mem::ManuallyDrop;
use std::time::Duration;

use otomachi_common::OtomachiError;
use otomachi_encoder::EncodedAudioPacket;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform, MF_E_NOTACCEPTING,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION,
    MF_MT_AAC_PAYLOAD_TYPE, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_MT_USER_DATA, MFAudioFormat_AAC, MFAudioFormat_Float,
    MFAudioFormat_PCM, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Audio,
    MFT_CATEGORY_AUDIO_ENCODER, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_REGISTER_TYPE_INFO, MFTEnumEx,
};
use windows::Win32::System::Com::CoTaskMemFree;

use super::{MFT_PROVIDES_SAMPLES_MASK, MfRuntime, allocated_string, enc_err};

/// AAC-LC frame length in samples per channel.
pub const AAC_FRAME_SAMPLES: usize = 1024;
/// Fixed part of HEAACWAVEINFO at the start of `MF_MT_USER_DATA`.
const HEAAC_WAVEINFO_LEN: usize = 12;
/// `MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION` for AAC-LC, level 2.
const AAC_PROFILE_LEVEL_LC_L2: u32 = 0x29;
/// Sampling frequencies with their ISO/IEC 14496-3 index.
const FREQUENCY_INDEX: [(u32, u8); 13] = [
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

/// Raw AAC-LC encoder (see the module docs).
pub struct AacEncoder {
    // Field order matters: the transform is released before `_mf` shuts MF down.
    transform: IMFTransform,
    sample_rate: u32,
    channels: u16,
    input_float: bool,
    asc: Vec<u8>,
    backend_name: String,
    /// `pts_ns` of the first frame; set by the first non-empty `encode`.
    base_pts_ns: Option<i64>,
    /// Samples per channel submitted so far (stamps the MFT input samples).
    samples_in: u64,
    /// Frames returned so far; frame `k` starts at `base + k * 1024` samples.
    frames_out: u64,
    _mf: MfRuntime,
}

// SAFETY: the MFT is only used through `&mut self`, so access is serialized.
// It is created in the MTA and may be moved between threads under that rule.
unsafe impl Send for AacEncoder {}

impl AacEncoder {
    /// Creates the encoder. `bitrate` is in bit/s (for example `160_000`).
    ///
    /// Input is 32-bit float PCM when the MFT accepts it, else 16-bit PCM.
    ///
    /// # Errors
    /// `Unsupported` if the configuration is outside 8 kHz..96 kHz, mono or
    /// stereo, or no AAC encoder MFT exists; `Encoding` if the MFT rejects
    /// the media types.
    pub fn new(sample_rate: u32, channels: u16, bitrate: u32) -> Result<Self, OtomachiError> {
        Self::with_input_format(sample_rate, channels, bitrate, true)
    }

    /// Like [`AacEncoder::new`], but `prefer_float = false` forces 16-bit PCM input.
    ///
    /// # Errors
    /// Same as [`AacEncoder::new`].
    pub fn with_input_format(
        sample_rate: u32,
        channels: u16,
        bitrate: u32,
        prefer_float: bool,
    ) -> Result<Self, OtomachiError> {
        if !(8_000..=96_000).contains(&sample_rate) || !(1..=2).contains(&channels) {
            return Err(OtomachiError::Unsupported(format!(
                "AAC needs 8-96 kHz and 1-2 channels, got {sample_rate} Hz x {channels}"
            )));
        }
        if bitrate < 8_000 {
            return Err(OtomachiError::Unsupported(format!(
                "AAC bitrate too low: {bitrate} bit/s"
            )));
        }

        let mf = MfRuntime::start()?;
        let (transform, backend_name) = activate_aac_encoder()?;
        // SAFETY: freshly activated transform; the output type must be set before the input type.
        unsafe { transform.SetOutputType(0, &output_type(sample_rate, channels, bitrate)?, 0) }
            .map_err(|e| enc_err("SetOutputType(AAC)", &e))?;

        let input_float =
            prefer_float && set_input(&transform, true, sample_rate, channels).is_ok();
        if !input_float {
            set_input(&transform, false, sample_rate, channels)?;
        }
        tracing::debug!(input_float, backend = %backend_name, "AAC encoder input negotiated");

        let asc = read_asc(&transform, sample_rate, channels)?;
        // SAFETY: plain stream notifications on a configured transform.
        unsafe {
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(|e| enc_err("BEGIN_STREAMING(AAC)", &e))?;
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(|e| enc_err("START_OF_STREAM(AAC)", &e))?;
        }
        Ok(Self {
            transform,
            sample_rate,
            channels,
            input_float,
            asc,
            backend_name,
            base_pts_ns: None,
            samples_in: 0,
            frames_out: 0,
            _mf: mf,
        })
    }

    /// Sampling rate in Hz.
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Channel count.
    #[must_use]
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// Friendly name of the MFT in use.
    #[must_use]
    pub fn backend_name(&self) -> &str {
        &self.backend_name
    }

    /// True when the MFT takes 32-bit float input (otherwise 16-bit PCM).
    #[must_use]
    pub const fn uses_float_input(&self) -> bool {
        self.input_float
    }

    /// AudioSpecificConfig for the MP4 `esds` box (2 bytes for AAC-LC 48 kHz stereo).
    #[must_use]
    pub fn audio_specific_config(&self) -> Vec<u8> {
        self.asc.clone()
    }

    /// Encodes interleaved PCM and returns the AAC frames that became ready.
    ///
    /// `pts_ns` is the timestamp of the first sample of the first non-empty
    /// call; later calls are assumed contiguous and their `pts_ns` is not used.
    ///
    /// # Errors
    /// `Encoding` if the length is not a multiple of the channel count or MF
    /// fails.
    pub fn encode(
        &mut self,
        pcm: &[f32],
        pts_ns: i64,
    ) -> Result<Vec<EncodedAudioPacket>, OtomachiError> {
        let channels = usize::from(self.channels);
        if pcm.len() % channels != 0 {
            return Err(OtomachiError::Encoding(format!(
                "PCM length {} is not a multiple of {channels} channels",
                pcm.len()
            )));
        }
        if pcm.is_empty() {
            return Ok(Vec::new());
        }
        let base = *self.base_pts_ns.get_or_insert(pts_ns);
        let frames = (pcm.len() / channels) as u64;

        let bytes = self.pcm_bytes(pcm);
        // The MFT requires a timestamp and duration on every input sample (100 ns units).
        let time_hns = (base + samples_to_ns(self.samples_in, self.sample_rate)) / 100;
        let duration_hns = samples_to_ns(frames, self.sample_rate) / 100;
        self.samples_in += frames;
        let sample = input_sample(&bytes, time_hns, duration_hns)?;
        let mut packets = Vec::new();
        let mut attempts = 0u32;
        loop {
            // SAFETY: valid sample for input stream 0.
            match unsafe { self.transform.ProcessInput(0, &sample, 0) } {
                Ok(()) => break,
                // The MFT wants its output collected first; then retry the same input.
                Err(e) if e.code() == MF_E_NOTACCEPTING && attempts < 16 => {
                    attempts += 1;
                    self.collect(&mut packets)?;
                }
                Err(e) => return Err(enc_err("ProcessInput(AAC)", &e)),
            }
        }
        self.collect(&mut packets)?;
        Ok(packets)
    }

    /// Flushes the encoder: returns the remaining frames (the last one is
    /// padded with silence). The encoder can keep receiving input afterwards.
    ///
    /// # Errors
    /// `Encoding` if MF fails.
    pub fn drain(&mut self) -> Result<Vec<EncodedAudioPacket>, OtomachiError> {
        // SAFETY: drain request on a streaming transform.
        unsafe { self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) }
            .map_err(|e| enc_err("COMMAND_DRAIN(AAC)", &e))?;
        let mut packets = Vec::new();
        self.collect(&mut packets)?;
        // SAFETY: re-arms the stream so the encoder accepts input after a drain.
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
        }
        .map_err(|e| enc_err("START_OF_STREAM(AAC, after drain)", &e))?;
        Ok(packets)
    }

    fn pcm_bytes(&self, pcm: &[f32]) -> Vec<u8> {
        if self.input_float {
            pcm.iter().flat_map(|s| s.to_le_bytes()).collect()
        } else {
            pcm.iter()
                .flat_map(|s| f32_to_i16(*s).to_le_bytes())
                .collect()
        }
    }

    /// Calls `ProcessOutput` until the MFT needs more input.
    fn collect(&mut self, packets: &mut Vec<EncodedAudioPacket>) -> Result<(), OtomachiError> {
        while let Some(data) = self.process_output()? {
            let base = self.base_pts_ns.unwrap_or(0);
            let index = self.frames_out;
            self.frames_out += 1;
            packets.push(EncodedAudioPacket {
                pts_ns: frame_pts(base, index, self.sample_rate),
                duration: frame_duration(self.sample_rate),
                data,
            });
        }
        Ok(())
    }

    /// One `ProcessOutput`. `Ok(None)` means the MFT needs more input.
    fn process_output(&mut self) -> Result<Option<Vec<u8>>, OtomachiError> {
        // SAFETY: stream info query on a configured MFT.
        let info = unsafe { self.transform.GetOutputStreamInfo(0) }
            .map_err(|e| enc_err("GetOutputStreamInfo(AAC)", &e))?;
        let provides = info.dwFlags & MFT_PROVIDES_SAMPLES_MASK != 0;
        let own_sample = if provides {
            None
        } else {
            // SAFETY: an output sample sized as the MFT asked for.
            Some(unsafe {
                let buf = MFCreateMemoryBuffer(info.cbSize.max(1))
                    .map_err(|e| enc_err("MFCreateMemoryBuffer(AAC out)", &e))?;
                let s = MFCreateSample().map_err(|e| enc_err("MFCreateSample(AAC out)", &e))?;
                s.AddBuffer(&buf)
                    .map_err(|e| enc_err("AddBuffer(AAC out)", &e))?;
                s
            })
        };

        let mut out = MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(own_sample),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        };
        let mut status = 0u32;
        // SAFETY: `out` is one valid MFT_OUTPUT_DATA_BUFFER; `status` is a valid out pointer.
        let res = unsafe {
            self.transform
                .ProcessOutput(0, std::slice::from_mut(&mut out), &mut status)
        };
        // SAFETY: after the call, the sample and event ownership is ours; each
        // field is taken exactly once so the locals release them.
        let (sample, _events) = unsafe {
            (
                ManuallyDrop::take(&mut out.pSample),
                ManuallyDrop::take(&mut out.pEvents),
            )
        };
        match res {
            Ok(()) => match sample {
                Some(s) => Ok(Some(sample_bytes(&s)?)),
                None => Err(OtomachiError::Encoding(
                    "AAC MFT returned no output sample".into(),
                )),
            },
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(None),
            Err(e) => Err(enc_err("ProcessOutput(AAC)", &e)),
        }
    }
}

impl Drop for AacEncoder {
    fn drop(&mut self) {
        // SAFETY: best-effort end-of-stream notification; the transform is released after this.
        let _ = unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0)
        };
    }
}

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

/// Activates the first "AAC Encoder" MFT that starts. Returns it with its friendly name.
fn activate_aac_encoder() -> Result<(IMFTransform, String), OtomachiError> {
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

    let mut activates = Vec::with_capacity(count as usize);
    if !array.is_null() {
        for i in 0..count as usize {
            // SAFETY: MFTEnumEx returned `count` entries; each is moved out once.
            if let Some(a) = unsafe { std::ptr::read(array.add(i)) } {
                activates.push(a);
            }
        }
        // SAFETY: the array was allocated with CoTaskMemAlloc and its elements were moved out.
        unsafe { CoTaskMemFree(Some(array.cast_const().cast())) };
    }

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

fn output_type(
    sample_rate: u32,
    channels: u16,
    bitrate: u32,
) -> Result<IMFMediaType, OtomachiError> {
    // SAFETY: attribute setters on a freshly created media type.
    unsafe {
        let ty = MFCreateMediaType().map_err(|e| enc_err("MFCreateMediaType(AAC)", &e))?;
        let r = (|| -> windows::core::Result<()> {
            ty.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            ty.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            ty.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate)?;
            ty.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(channels))?;
            ty.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            ty.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bitrate / 8)?;
            ty.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?; // raw AAC, no ADTS
            ty.SetUINT32(
                &MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION,
                AAC_PROFILE_LEVEL_LC_L2,
            )?;
            Ok(())
        })();
        r.map_err(|e| enc_err("configuring AAC output type", &e))?;
        Ok(ty)
    }
}

fn set_input(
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
    // SAFETY: attribute setters on a freshly created media type; SetInputType is
    // called on a transform whose output type is already set.
    unsafe {
        let ty = MFCreateMediaType().map_err(|e| enc_err("MFCreateMediaType(PCM)", &e))?;
        let r = (|| -> windows::core::Result<()> {
            ty.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            ty.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
            ty.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate)?;
            ty.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(channels))?;
            ty.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, bits)?;
            ty.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)?;
            ty.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, sample_rate * block_align)?;
            Ok(())
        })();
        r.map_err(|e| enc_err("configuring AAC input type", &e))?;
        transform
            .SetInputType(0, &ty, 0)
            .map_err(|e| enc_err("SetInputType(AAC)", &e))
    }
}

/// Reads the ASC from `MF_MT_USER_DATA` (after the 12-byte HEAACWAVEINFO prefix).
fn read_asc(
    transform: &IMFTransform,
    sample_rate: u32,
    channels: u16,
) -> Result<Vec<u8>, OtomachiError> {
    // SAFETY: querying the negotiated output type of a configured MFT.
    let ty = unsafe { transform.GetOutputCurrentType(0) }
        .map_err(|e| enc_err("GetOutputCurrentType(AAC)", &e))?;
    // SAFETY: the blob is read into an owned buffer of exactly the reported size.
    let blob = unsafe {
        ty.GetBlobSize(&MF_MT_USER_DATA).ok().and_then(|size| {
            let mut buf = vec![0u8; size as usize];
            ty.GetBlob(&MF_MT_USER_DATA, &mut buf, None)
                .ok()
                .map(|()| buf)
        })
    };
    match blob {
        Some(b) if b.len() > HEAAC_WAVEINFO_LEN => Ok(b[HEAAC_WAVEINFO_LEN..].to_vec()),
        _ => {
            tracing::warn!("AAC MFT reported no MF_MT_USER_DATA; building AudioSpecificConfig");
            aac_lc_asc(sample_rate, channels)
        }
    }
}

/// Wraps PCM bytes in a Media Foundation sample with its time and duration (100 ns units).
fn input_sample(
    bytes: &[u8],
    time_hns: i64,
    duration_hns: i64,
) -> Result<IMFSample, OtomachiError> {
    let len = u32::try_from(bytes.len())
        .map_err(|_| OtomachiError::Encoding("audio block too large".into()))?;
    // SAFETY: the buffer is locked, written within its `len` capacity and unlocked;
    // the sample holds a reference to it after AddBuffer.
    unsafe {
        let buf: IMFMediaBuffer =
            MFCreateMemoryBuffer(len).map_err(|e| enc_err("MFCreateMemoryBuffer(PCM)", &e))?;
        let mut ptr = std::ptr::null_mut::<u8>();
        buf.Lock(&mut ptr, None, None)
            .map_err(|e| enc_err("audio buffer Lock", &e))?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        buf.Unlock()
            .map_err(|e| enc_err("audio buffer Unlock", &e))?;
        buf.SetCurrentLength(len)
            .map_err(|e| enc_err("audio SetCurrentLength", &e))?;
        let sample = MFCreateSample().map_err(|e| enc_err("MFCreateSample(PCM)", &e))?;
        sample
            .AddBuffer(&buf)
            .map_err(|e| enc_err("AddBuffer(PCM)", &e))?;
        sample
            .SetSampleTime(time_hns)
            .map_err(|e| enc_err("SetSampleTime(PCM)", &e))?;
        sample
            .SetSampleDuration(duration_hns)
            .map_err(|e| enc_err("SetSampleDuration(PCM)", &e))?;
        Ok(sample)
    }
}

/// Copies the bytes of an output sample into an owned Vec.
fn sample_bytes(sample: &IMFSample) -> Result<Vec<u8>, OtomachiError> {
    // SAFETY: the contiguous buffer is locked for reading `cur` bytes, copied and unlocked.
    unsafe {
        let buf: IMFMediaBuffer = sample
            .ConvertToContiguousBuffer()
            .map_err(|e| enc_err("ConvertToContiguousBuffer(AAC)", &e))?;
        let mut ptr = std::ptr::null_mut::<u8>();
        let mut cur = 0u32;
        buf.Lock(&mut ptr, None, Some(&mut cur))
            .map_err(|e| enc_err("AAC output Lock", &e))?;
        let data = std::slice::from_raw_parts(ptr, cur as usize).to_vec();
        buf.Unlock().map_err(|e| enc_err("AAC output Unlock", &e))?;
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    /// Interleaved stereo 440 Hz sine at half scale.
    fn sine(frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let s = (2.0 * std::f64::consts::PI * 440.0 * i as f64 / f64::from(SR)).sin()
                    as f32
                    * 0.5;
                [s, s]
            })
            .collect()
    }

    #[test]
    fn asc_for_aac_lc_48k_stereo_is_0x1190() {
        assert_eq!(aac_lc_asc(48_000, 2).unwrap(), vec![0x11, 0x90]);
        assert_eq!(aac_lc_asc(44_100, 2).unwrap(), vec![0x12, 0x10]);
        assert!(aac_lc_asc(47_000, 2).is_err());
        assert!(aac_lc_asc(48_000, 0).is_err());
    }

    #[test]
    fn f32_to_i16_clamps_and_scales() {
        assert_eq!(f32_to_i16(0.0), 0);
        assert_eq!(f32_to_i16(1.0), 32767);
        assert_eq!(f32_to_i16(-1.0), -32767);
        assert_eq!(f32_to_i16(3.0), 32767);
        assert_eq!(f32_to_i16(-3.0), -32767);
        assert_eq!(f32_to_i16(f32::NAN), 0);
    }

    #[test]
    fn frame_timing_is_exact_and_frames_are_1024_samples() {
        assert_eq!(frame_duration(SR).as_nanos(), 21_333_333);
        assert_eq!(frame_pts(5, 0, SR), 5);
        // 1000 frames = 1000 * 1024 samples = 21.333... s, floored once (no drift).
        assert_eq!(frame_pts(0, 1000, SR), 21_333_333_333);
    }

    fn encode_one_second(enc: &mut AacEncoder) -> Vec<EncodedAudioPacket> {
        let pcm = sine(SR as usize);
        let mut packets = Vec::new();
        let block = 480usize; // 10 ms of audio per call
        for (n, chunk) in pcm.chunks(block * 2).enumerate() {
            let pts = (n as i128 * block as i128 * 1_000_000_000 / i128::from(SR)) as i64;
            packets.extend(enc.encode(chunk, pts).unwrap());
        }
        packets.extend(enc.drain().unwrap());
        packets
    }

    #[test]
    fn one_second_sine_encodes_to_1024_sample_frames() {
        let _serial = crate::serial_media_test();
        let mut enc = AacEncoder::new(SR, 2, 160_000).expect("AAC Encoder MFT");
        assert_eq!(enc.audio_specific_config(), vec![0x11, 0x90]);
        let packets = encode_one_second(&mut enc);

        // 48000 / 1024 = 46.875 frames; the drain flushes the partial one.
        assert!(
            (46..=48).contains(&packets.len()),
            "{} frames",
            packets.len()
        );
        for (i, p) in packets.iter().enumerate() {
            assert_eq!(p.duration.as_nanos(), 21_333_333, "frame {i}");
            assert!(!p.data.is_empty(), "frame {i} is empty");
            assert!(p.data.len() < 2048, "frame {i} is {} bytes", p.data.len());
            if i > 0 {
                let step = p.pts_ns - packets[i - 1].pts_ns;
                assert!(
                    (21_333_333..=21_333_334).contains(&step),
                    "step {step} at {i}"
                );
            }
        }
    }

    #[test]
    fn pcm16_input_path_produces_the_same_frame_layout() {
        let _serial = crate::serial_media_test();
        let mut enc = AacEncoder::with_input_format(SR, 2, 160_000, false).unwrap();
        assert!(!enc.uses_float_input());
        let packets = encode_one_second(&mut enc);
        assert!(
            (46..=48).contains(&packets.len()),
            "{} frames",
            packets.len()
        );
        assert!(packets.iter().all(|p| p.duration.as_nanos() == 21_333_333));
    }

    #[test]
    fn rejects_bad_configuration_and_odd_pcm_length() {
        let _serial = crate::serial_media_test();
        assert!(AacEncoder::new(48_000, 6, 160_000).is_err());
        assert!(AacEncoder::new(4_000, 2, 160_000).is_err());
        let mut enc = AacEncoder::new(SR, 2, 160_000).unwrap();
        assert!(enc.encode(&[0.0; 3], 0).is_err());
        assert!(enc.encode(&[], 0).unwrap().is_empty());
    }
}
