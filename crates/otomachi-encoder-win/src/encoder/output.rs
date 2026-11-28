//! Driving an MFT's output: asynchronous events, `ProcessOutput` and packets.

use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};

use otomachi_common::{Codec, OtomachiError};
use otomachi_encoder::EncodedPacket;
use windows::Win32::Media::MediaFoundation::{
    IMFSample, METransformDrainComplete, METransformHaveOutput, METransformNeedInput,
    MF_E_NO_EVENTS_AVAILABLE, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_EVENT_FLAG_NO_WAIT, MFCreateMemoryBuffer, MFCreateSample, MFSampleExtension_CleanPoint,
    MFT_OUTPUT_DATA_BUFFER,
};

use super::session::Session;
use crate::bitstream::{
    bitstream_is_keyframe, inband_codec_config, ivf_prefix_len, len_without_padding,
};
use crate::mf::{MFT_PROVIDES_SAMPLES_MASK, enc_err, with_sample_bytes};

/// MF time unit: 100 ns.
pub(super) const NS_PER_HNS: i64 = 100;
/// Raw `MediaEventType` values of the events driving asynchronous MFTs.
const EVT_NEED_INPUT: u32 = METransformNeedInput.0 as u32;
const EVT_HAVE_OUTPUT: u32 = METransformHaveOutput.0 as u32;
pub(super) const EVT_DRAIN_COMPLETE: u32 = METransformDrainComplete.0 as u32;
/// Upper bound for waiting on an asynchronous encoder before reporting an error.
pub(super) const ASYNC_TIMEOUT: Duration = Duration::from_secs(5);
/// Sleep between polls when an asynchronous encoder has no event pending.
pub(super) const ASYNC_POLL_SLEEP: Duration = Duration::from_micros(200);

/// Result of asking an MFT for one output sample.
enum OutputStep {
    Packet(EncodedPacket),
    /// Nothing to emit right now; ask again (e.g. after a stream change).
    Continue,
    /// The MFT needs more input before it can produce output.
    Idle,
}

/// Copies the bytes of an output sample, without the padding some rate
/// controls add, so the replay buffer never holds it.
fn sample_data(codec: Codec, sample: &IMFSample) -> Result<Vec<u8>, OtomachiError> {
    let mut data = with_sample_bytes(sample, |output| {
        output[..len_without_padding(codec, output)].to_vec()
    })?;
    if codec == Codec::Av1 {
        data.drain(..ivf_prefix_len(&data));
    }
    Ok(data)
}

/// A sample with a memory buffer of `size` bytes, for MFTs that do not
/// allocate their output.
fn output_sample(size: u32) -> windows::core::Result<IMFSample> {
    // SAFETY: allocating a buffer and a sample has no preconditions.
    let buffer = unsafe { MFCreateMemoryBuffer(size.max(1)) }?;
    // SAFETY: as above.
    let sample = unsafe { MFCreateSample() }?;
    // SAFETY: both objects are valid.
    unsafe { sample.AddBuffer(&buffer) }?;
    Ok(sample)
}

impl Session {
    fn sample_to_packet(&mut self, sample: &IMFSample) -> Result<EncodedPacket, OtomachiError> {
        let codec = self.settings.codec;
        let data = sample_data(codec, sample)?;
        // SAFETY: property getters on a valid sample.
        let time = unsafe { sample.GetSampleTime() }.unwrap_or(0);
        // SAFETY: as above.
        let duration = unsafe { sample.GetSampleDuration() }.map_or_else(
            |_| self.settings.frame_duration(),
            |d| Duration::from_nanos(u64::try_from(d.max(0)).unwrap_or(0) * NS_PER_HNS as u64),
        );
        // SAFETY: as above.
        let clean =
            unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.is_ok_and(|v| v != 0);
        let is_keyframe = clean || bitstream_is_keyframe(codec, &data);
        if is_keyframe && self.codec_config.is_none() {
            self.codec_config = inband_codec_config(codec, &data);
        }
        Ok(EncodedPacket {
            pts_ns: time.saturating_mul(NS_PER_HNS),
            duration,
            data,
            is_keyframe,
        })
    }

    /// Renegotiates after `MF_E_TRANSFORM_STREAM_CHANGE`.
    fn renegotiate_output(&mut self) -> Result<(), OtomachiError> {
        // SAFETY: the first type the MFT offers.
        let ty = unsafe { self.transform.GetOutputAvailableType(0, 0) }
            .map_err(|e| enc_err("GetOutputAvailableType", &e))?;
        // SAFETY: setting a type the MFT just offered.
        unsafe { self.transform.SetOutputType(0, &ty, 0) }
            .map_err(|e| enc_err("SetOutputType(change)", &e))?;
        self.refresh_codec_config();
        Ok(())
    }

    /// Performs one `ProcessOutput` call on stream 0.
    fn process_output(&mut self) -> Result<OutputStep, OtomachiError> {
        // SAFETY: stream info query on a configured MFT.
        let info = unsafe { self.transform.GetOutputStreamInfo(0) }
            .map_err(|e| enc_err("GetOutputStreamInfo", &e))?;
        let own_sample = if info.dwFlags & MFT_PROVIDES_SAMPLES_MASK != 0 {
            None
        } else {
            Some(output_sample(info.cbSize).map_err(|e| enc_err("output sample", &e))?)
        };
        let mut out = MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(own_sample),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        };
        let mut status = 0u32;
        // SAFETY: one valid MFT_OUTPUT_DATA_BUFFER and a valid status pointer.
        let result = unsafe {
            self.transform
                .ProcessOutput(0, std::slice::from_mut(&mut out), &mut status)
        };
        // SAFETY: after the call the sample (ours or the MFT's) is ours; it is
        // taken exactly once and released when the local drops.
        let sample = unsafe { ManuallyDrop::take(&mut out.pSample) };
        // SAFETY: same ownership rule for the event collection.
        drop(unsafe { ManuallyDrop::take(&mut out.pEvents) });
        match result {
            Ok(()) => match sample {
                Some(s) => Ok(OutputStep::Packet(self.sample_to_packet(&s)?)),
                None => Ok(OutputStep::Continue),
            },
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(OutputStep::Idle),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                self.renegotiate_output()?;
                Ok(OutputStep::Continue)
            }
            Err(e) => Err(enc_err("ProcessOutput", &e)),
        }
    }

    /// Synchronous MFTs: calls `ProcessOutput` until it needs more input.
    pub(super) fn collect_outputs(
        &mut self,
        packets: &mut Vec<EncodedPacket>,
    ) -> Result<(), OtomachiError> {
        loop {
            match self.process_output()? {
                OutputStep::Packet(p) => packets.push(p),
                OutputStep::Continue => {}
                OutputStep::Idle => return Ok(()),
            }
        }
    }

    /// Handles one event without blocking. Returns its type, or `None` if no
    /// event was pending.
    pub(super) fn poll_event(
        &mut self,
        packets: &mut Vec<EncodedPacket>,
    ) -> Result<Option<u32>, OtomachiError> {
        let Some(generator) = self.events.as_ref() else {
            return Ok(None);
        };
        // SAFETY: non-blocking poll on a live event generator.
        let event = match unsafe { generator.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
            Ok(event) => event,
            Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(None),
            Err(e) => return Err(enc_err("GetEvent", &e)),
        };
        // SAFETY: type query on a live event.
        let kind = unsafe { event.GetType() }.map_err(|e| enc_err("IMFMediaEvent::GetType", &e))?;
        match kind {
            EVT_NEED_INPUT => self.input_credits += 1,
            // Exactly one ProcessOutput per METransformHaveOutput; any other
            // call returns E_UNEXPECTED.
            EVT_HAVE_OUTPUT => {
                if let OutputStep::Packet(p) = self.process_output()? {
                    packets.push(p);
                }
            }
            _ => {}
        }
        Ok(Some(kind))
    }

    /// Lets the encoder make progress: handles an event (or the pending output
    /// of a synchronous MFT) and sleeps briefly when there is none. Fails past
    /// `deadline`.
    pub(super) fn make_progress(
        &mut self,
        packets: &mut Vec<EncodedPacket>,
        deadline: Instant,
    ) -> Result<(), OtomachiError> {
        if self.events.is_none() {
            self.collect_outputs(packets)?;
        } else if self.poll_event(packets)?.is_some() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(OtomachiError::Encoding(
                "timed out waiting for the encoder".into(),
            ));
        }
        std::thread::sleep(ASYNC_POLL_SLEEP);
        Ok(())
    }
}
