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
//! No encoder delay needs compensating: clicks fed to the Microsoft AAC MFT
//! come out at the very sample they went in, as FFmpeg decodes its frames
//! (measured, ADR-042).
//!
//! AudioSpecificConfig (ASC): read from `MF_MT_USER_DATA` on the negotiated
//! output type. That blob starts with the 12-byte fixed part of HEAACWAVEINFO
//! (payload type, profile level, struct type and reserved fields); the ASC
//! follows at byte 12. If the blob is missing, the ASC of AAC-LC is built here.
//! For AAC-LC, 48 kHz stereo, the ASC is `0x11 0x90`.

use std::mem::ManuallyDrop;

use otomachi_common::OtomachiError;
use otomachi_encoder::EncodedAudioPacket;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaType, IMFSample, IMFTransform, MF_E_NOTACCEPTING,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION,
    MF_MT_AAC_PAYLOAD_TYPE, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_MT_USER_DATA, MFAudioFormat_AAC, MFAudioFormat_Float,
    MFAudioFormat_PCM, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Audio,
    MFT_CATEGORY_AUDIO_ENCODER, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_REGISTER_TYPE_INFO, MFTEnumEx,
};

use crate::mf::{MFT_PROVIDES_SAMPLES_MASK, MfRuntime, allocated_string, enc_err};

mod format;
mod mft;

use format::*;
use mft::*;

/// AAC-LC frame length in samples per channel.
pub const AAC_FRAME_SAMPLES: usize = 1024;
/// Fixed part of HEAACWAVEINFO at the start of `MF_MT_USER_DATA`.
const HEAAC_WAVEINFO_LEN: usize = 12;
/// `MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION` for AAC-LC, level 2.
const AAC_PROFILE_LEVEL_LC_L2: u32 = 0x29;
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
        // SAFETY: plain stream notification on a configured transform.
        unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0) }
            .map_err(|e| enc_err("BEGIN_STREAMING(AAC)", &e))?;
        // SAFETY: as above.
        unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0) }
            .map_err(|e| enc_err("START_OF_STREAM(AAC)", &e))?;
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
            Some(mft::output_sample(info.cbSize)?)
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
        // SAFETY: after the call the sample is ours; taken exactly once.
        let sample = unsafe { ManuallyDrop::take(&mut out.pSample) };
        // SAFETY: same ownership rule for the event collection.
        drop(unsafe { ManuallyDrop::take(&mut out.pEvents) });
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

#[cfg(test)]
mod tests;
