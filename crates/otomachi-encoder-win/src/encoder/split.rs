//! Conversion on the capture's GPU and encoding on another one, through system
//! memory (ADR-045). Benchmark-only: the app never opens an encoder this way.

use std::time::Duration;

use otomachi_common::OtomachiError;
use otomachi_encoder::EncodedPacket;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};

use super::MfVideoEncoder;
use super::session::Session;
use crate::adapter::{Adapter, video_device};
use crate::gpu::Readback;
use crate::ladder::Route;
use crate::settings::{EncoderOptions, EncoderSettings};

pub(super) struct Split(Readback);

impl Split {
    /// Converts `src` and encodes the frame read back from the GPU, which is
    /// the one before it: one frame of delay, so the read does not wait.
    pub(super) fn encode(
        &mut self,
        session: &mut Session,
        src: &ID3D11Texture2D,
        crop: (u32, u32),
        pts_ns: i64,
        duration: Duration,
    ) -> Result<Vec<EncodedPacket>, OtomachiError> {
        self.0.push(src, crop, pts_ns, duration)?;
        match self.0.pop_ready()? {
            Some(f) => session.encode_nv12(f.nv12, f.pts_ns, f.duration),
            None => Ok(Vec::new()),
        }
    }

    /// Encodes the frames still on the GPU.
    pub(super) fn flush(
        &mut self,
        session: &mut Session,
    ) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let mut packets = Vec::new();
        while let Some(f) = self.0.pop(0)? {
            packets.extend(session.encode_nv12(f.nv12, f.pts_ns, f.duration)?);
        }
        Ok(packets)
    }
}

impl MfVideoEncoder {
    /// Converts frames on `capture` and encodes them with the hardware of the
    /// process's default GPU, which must be another one. Feed it with
    /// [`Self::encode_gpu`].
    ///
    /// # Errors
    /// When both are the same GPU, or no hardware encoder of the default one
    /// takes frames from system memory.
    pub fn open_split(
        settings: EncoderSettings,
        mut options: EncoderOptions,
        capture: &ID3D11Device,
    ) -> Result<Self, OtomachiError> {
        let default = video_device(None)?;
        let (from, to) = (Adapter::of_device(capture)?, Adapter::of_device(&default)?);
        if from.luid == to.luid {
            return Err(OtomachiError::Unsupported(format!(
                "split encoding needs two GPUs, and both are {from}"
            )));
        }
        options.device = Some(default);
        options.textures = false;
        options.software = false;
        let mut encoder = Self::open(settings, options)?;
        let active = encoder.active_route();
        let listed_for_it = active.rejected.is_empty();
        if active.route != Route::HardwareMemory || !listed_for_it {
            return Err(OtomachiError::Unsupported(format!(
                "no hardware encoder of {to} takes frames from system memory \
                 (the first that worked: {})",
                active.backend
            )));
        }
        tracing::warn!(
            convert = %from,
            encode = %to,
            backend = %active.backend,
            "benchmark: converting and encoding on different GPUs"
        );
        encoder.split = Some(Split(Readback::new(
            capture,
            settings.width,
            settings.height,
        )?));
        Ok(encoder)
    }
}
