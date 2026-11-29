//! Feeding frames to an MFT, and draining it.

use std::time::{Duration, Instant};

use otomachi_common::OtomachiError;
use otomachi_encoder::EncodedPacket;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncVideoForceKeyFrame, IMFSample, MF_E_NOTACCEPTING, MFT_MESSAGE_COMMAND_DRAIN,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM,
};

use super::output::{ASYNC_POLL_SLEEP, ASYNC_TIMEOUT, EVT_DRAIN_COMPLETE, NS_PER_HNS};
use super::session::Session;
use crate::gpu::{GpuPath, surface_sample};
use crate::mf::{enc_err, memory_sample, set_sample_times, variant_u32};

fn set_times(sample: &IMFSample, pts_ns: i64, duration: Duration) -> Result<(), OtomachiError> {
    let duration = i64::try_from(duration.as_nanos() / NS_PER_HNS as u128).unwrap_or(i64::MAX);
    set_sample_times(sample, pts_ns / NS_PER_HNS, duration)
}

impl Session {
    /// Asks for an IDR as the next frame.
    pub(super) fn request_keyframe(&self) {
        if let Some(api) = &self.codec_api {
            // SAFETY: valid GUID/VARIANT; refusal is not an error.
            let _ = unsafe { api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &variant_u32(1)) };
        }
    }

    pub(crate) fn encode_nv12(
        &mut self,
        nv12: &[u8],
        pts_ns: i64,
        duration: Duration,
    ) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let sample = memory_sample(nv12)?;
        set_times(&sample, pts_ns, duration)?;
        let mut packets = Vec::new();
        self.submit(&sample, &mut packets)?;
        Ok(packets)
    }

    /// Encodes the even `crop_w`x`crop_h` region of a BGRA texture of the shared
    /// device, converted and scaled on the GPU.
    pub(crate) fn encode_texture(
        &mut self,
        src: &ID3D11Texture2D,
        crop_w: u32,
        crop_h: u32,
        pts_ns: i64,
        duration: Duration,
    ) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let mut packets = Vec::new();
        let slot = self.free_slot(&mut packets)?;
        let Some(gpu) = self.gpu.as_mut() else {
            return Err(OtomachiError::Unsupported("GPU path not active".into()));
        };
        let sample = gpu.sample(src, crop_w, crop_h, slot)?;
        set_times(&sample, pts_ns, duration)?;
        // On failure `sample` is dropped here, which returns its slot.
        self.submit(&sample, &mut packets)?;
        Ok(packets)
    }

    /// The conversion of [`Self::encode_texture`] without the encode: the
    /// sample is released at once, and the work is flushed to the GPU.
    pub(super) fn convert_only(
        &mut self,
        src: &ID3D11Texture2D,
        crop_w: u32,
        crop_h: u32,
    ) -> Result<(), OtomachiError> {
        let mut packets = Vec::new();
        let slot = self.free_slot(&mut packets)?;
        let gpu = self.active_gpu()?;
        drop(gpu.sample(src, crop_w, crop_h, slot)?);
        gpu.flush();
        Ok(())
    }

    /// The conversion of `src` into a pool texture that stays taken.
    pub(super) fn prepare(
        &mut self,
        src: &ID3D11Texture2D,
        crop_w: u32,
        crop_h: u32,
    ) -> Result<ID3D11Texture2D, OtomachiError> {
        let mut packets = Vec::new();
        let slot = self.free_slot(&mut packets)?;
        self.active_gpu()?.convert(src, crop_w, crop_h, slot)
    }

    /// Encodes an NV12 texture from [`Self::prepare`].
    pub(super) fn encode_converted(
        &mut self,
        nv12: &ID3D11Texture2D,
        pts_ns: i64,
        duration: Duration,
    ) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let sample = surface_sample(nv12)?;
        set_times(&sample, pts_ns, duration)?;
        let mut packets = Vec::new();
        self.submit(&sample, &mut packets)?;
        Ok(packets)
    }

    fn active_gpu(&mut self) -> Result<&mut GpuPath, OtomachiError> {
        self.gpu
            .as_mut()
            .ok_or_else(|| OtomachiError::Unsupported("GPU path not active".into()))
    }

    /// A free NV12 texture, waiting for the MFT to release one if the pool is
    /// exhausted (backpressure).
    fn free_slot(&mut self, packets: &mut Vec<EncodedPacket>) -> Result<usize, OtomachiError> {
        let deadline = Instant::now() + ASYNC_TIMEOUT;
        loop {
            let Some(gpu) = self.gpu.as_ref() else {
                return Err(OtomachiError::Unsupported("GPU path not active".into()));
            };
            if let Some(slot) = gpu.take_slot() {
                return Ok(slot);
            }
            self.make_progress(packets, deadline)?;
        }
    }

    /// Feeds one sample (forcing a keyframe on the manual GOP boundary) and
    /// appends the packets that are ready.
    fn submit(
        &mut self,
        sample: &IMFSample,
        packets: &mut Vec<EncodedPacket>,
    ) -> Result<(), OtomachiError> {
        if self.manual_gop && self.frame_index % u64::from(self.settings.gop_frames.max(1)) == 0 {
            self.request_keyframe();
        }
        self.frame_index += 1;
        if self.events.is_some() {
            return self.submit_async(sample, packets);
        }
        // SAFETY: valid sample for input stream 0.
        unsafe { self.transform.ProcessInput(0, sample, 0) }
            .map_err(|e| enc_err("ProcessInput", &e))?;
        self.collect_outputs(packets)
    }

    /// Asynchronous MFT: waits for an input slot (`METransformNeedInput`),
    /// submits and collects the outputs already available.
    fn submit_async(
        &mut self,
        sample: &IMFSample,
        packets: &mut Vec<EncodedPacket>,
    ) -> Result<(), OtomachiError> {
        let deadline = Instant::now() + ASYNC_TIMEOUT;
        while self.input_credits == 0 {
            self.make_progress(packets, deadline)?;
        }
        loop {
            // SAFETY: valid sample for input stream 0; an input slot was granted.
            match unsafe { self.transform.ProcessInput(0, sample, 0) } {
                Ok(()) => break,
                Err(e) if e.code() == MF_E_NOTACCEPTING => {
                    self.make_progress(packets, deadline)?;
                }
                Err(e) => return Err(enc_err("ProcessInput", &e)),
            }
        }
        self.input_credits -= 1;
        self.pending_input = true;
        while self.poll_event(packets)?.is_some() {}
        Ok(())
    }

    /// Drains the encoder and returns all remaining packets. The stream stays
    /// usable afterwards.
    pub(crate) fn drain(&mut self) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let mut packets = Vec::new();
        let asynchronous = self.events.is_some();
        if asynchronous && !self.pending_input {
            // Nothing was submitted since the last drain.
            return Ok(packets);
        }
        // SAFETY: message send on a streaming MFT.
        unsafe { self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) }
            .map_err(|e| enc_err("COMMAND_DRAIN", &e))?;
        if !asynchronous {
            self.collect_outputs(&mut packets)?;
            return Ok(packets);
        }
        let deadline = Instant::now() + ASYNC_TIMEOUT;
        loop {
            match self.poll_event(&mut packets)? {
                Some(EVT_DRAIN_COMPLETE) => break,
                Some(_) => {}
                None if Instant::now() >= deadline => {
                    return Err(OtomachiError::Encoding(
                        "timed out draining the asynchronous encoder".into(),
                    ));
                }
                None => std::thread::sleep(ASYNC_POLL_SLEEP),
            }
        }
        // Every output arrived with its METransformHaveOutput event above.
        self.pending_input = false;
        self.input_credits = 0;
        // SAFETY: re-arms the stream so the encoder accepts input after a drain.
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
        }
        .map_err(|e| enc_err("START_OF_STREAM (after drain)", &e))?;
        Ok(packets)
    }
}
