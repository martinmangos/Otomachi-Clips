//! [`MfVideoEncoder`]: H.264 / HEVC / AV1 on Media Foundation.

mod ablation;
mod configure;
mod input;
mod output;
mod select;
mod session;
mod split;
#[cfg(test)]
mod tests;
mod trial;

use std::time::Duration;

use async_trait::async_trait;
use otomachi_capture::CapturedFrame;
use otomachi_common::OtomachiError;
use otomachi_encoder::{EncodedPacket, VideoEncoder};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

pub use ablation::PreparedFrame;
pub use select::{ActiveRoute, Rejection};
pub(crate) use select::{ladder_for, open_attempt};
pub(crate) use session::Session;
pub(crate) use trial::bgra_texture;

use crate::color::bgra_scale_to_nv12;
use crate::fault;
use crate::ladder::Route;
use crate::mf::MfRuntime;
use crate::settings::{EncoderOptions, EncoderSettings};

/// Video encoder backed by a Media Foundation transform (hardware async or
/// software sync), see the crate docs.
pub struct MfVideoEncoder {
    // Field order matters: the session (COM objects) drops before `_mf`
    // (`MFShutdown`).
    session: Session,
    /// Benchmark-only (ADR-045): frames converted on another GPU.
    split: Option<split::Split>,
    active: ActiveRoute,
    _mf: MfRuntime,
}

// SAFETY: the COM objects are only used through `&mut self` / `&self` of this
// struct, so access is serialized and never concurrent. They are created in the
// MTA and may be moved between threads under that discipline.
unsafe impl Send for MfVideoEncoder {}

impl MfVideoEncoder {
    /// Opens the best route without a capture device (system memory only).
    ///
    /// # Errors
    /// See [`Self::open`].
    pub fn new(settings: EncoderSettings) -> Result<Self, OtomachiError> {
        Self::open(settings, EncoderOptions::default())
    }

    /// Walks the route ladder (ADR-031) and opens the first route that really
    /// encodes: each is proven with a startup trial.
    ///
    /// # Errors
    /// Odd or zero dimensions and zero fps are reported as `Encoding`; if no
    /// route works, as `Unsupported` with the reason.
    pub fn open(settings: EncoderSettings, options: EncoderOptions) -> Result<Self, OtomachiError> {
        settings.validate()?;
        let mf = MfRuntime::start()?;
        let (session, active) = select::open_best(settings, &options)?;
        Ok(Self {
            session,
            split: None,
            active,
            _mf: mf,
        })
    }

    /// The route in use and the ones rejected before it.
    #[must_use]
    pub const fn active_route(&self) -> &ActiveRoute {
        &self.active
    }

    /// Friendly name of the MFT in use (e.g. "NVIDIA H.264 Encoder MFT").
    #[must_use]
    pub fn backend_name(&self) -> &str {
        &self.active.backend
    }

    /// True when the encoder runs on a hardware MFT.
    #[must_use]
    pub const fn is_hardware(&self) -> bool {
        self.active.route.is_hardware()
    }

    /// True when frames are converted on the GPU: feed them with
    /// [`Self::encode_gpu`] instead of [`Self::encode_scaled_sync`].
    #[must_use]
    pub const fn gpu_active(&self) -> bool {
        matches!(self.active.route, Route::HardwareTexture) || self.split.is_some()
    }

    /// Settings in use.
    #[must_use]
    pub const fn settings(&self) -> EncoderSettings {
        self.session.settings
    }

    /// Requests that the next encoded frame be an IDR keyframe.
    pub fn request_keyframe(&mut self) {
        self.session.request_keyframe();
    }

    /// Encodes a BGRA frame of the configured size.
    ///
    /// # Errors
    /// Fails if the frame size does not match the configuration or MF fails.
    pub fn encode_sync(
        &mut self,
        frame: &CapturedFrame,
    ) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let s = self.settings();
        self.encode_scaled_sync(frame, s.width as usize, s.height as usize)
    }

    /// Like [`Self::encode_sync`] for a frame of `src_w`x`src_h` BGRA that is
    /// scaled to the configured size during the NV12 conversion (ADR-023).
    ///
    /// # Errors
    /// Fails if the data length does not match `src_w`x`src_h` or MF fails.
    pub fn encode_scaled_sync(
        &mut self,
        frame: &CapturedFrame,
        src_w: usize,
        src_h: usize,
    ) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let s = self.settings();
        if frame.data.len() != src_w * src_h * 4 || src_w == 0 || src_h == 0 {
            return Err(OtomachiError::Encoding(format!(
                "frame size mismatch: expected {}x{} BGRA ({} bytes), got {} bytes",
                src_w,
                src_h,
                src_w * src_h * 4,
                frame.data.len()
            )));
        }
        let nv12 = bgra_scale_to_nv12(
            &frame.data,
            src_w,
            src_h,
            s.width as usize,
            s.height as usize,
        );
        let duration = self.duration_or_frame(frame.meta.duration);
        self.session.encode_nv12(&nv12, frame.meta.pts, duration)
    }

    /// Encodes one BGRA texture of the shared device (the even crop
    /// `crop_w`x`crop_h` at its top-left), converted to NV12 and scaled to the
    /// configured size on the GPU and given to the MFT without leaving VRAM.
    ///
    /// # Errors
    /// `Unsupported` when [`Self::gpu_active`] is false; otherwise any GPU or MF
    /// failure. The caller should then fall back to another route.
    pub fn encode_gpu(
        &mut self,
        src: &ID3D11Texture2D,
        crop_w: u32,
        crop_h: u32,
        pts_ns: i64,
        duration: Duration,
    ) -> Result<Vec<EncodedPacket>, OtomachiError> {
        if fault::encode_gpu() {
            return Err(OtomachiError::Encoding("injected: encode_gpu".into()));
        }
        let duration = self.duration_or_frame(duration);
        if let Some(split) = self.split.as_mut() {
            return split.encode(&mut self.session, src, (crop_w, crop_h), pts_ns, duration);
        }
        self.session
            .encode_texture(src, crop_w, crop_h, pts_ns, duration)
    }

    fn duration_or_frame(&self, duration: Duration) -> Duration {
        if duration.is_zero() {
            self.settings().frame_duration()
        } else {
            duration
        }
    }

    /// Drains the encoder and returns all remaining packets.
    ///
    /// # Errors
    /// Fails if Media Foundation reports an error or an asynchronous encoder
    /// does not finish draining in time.
    pub fn drain_sync(&mut self) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let mut packets = match self.split.as_mut() {
            Some(split) => split.flush(&mut self.session)?,
            None => Vec::new(),
        };
        packets.extend(self.session.drain()?);
        Ok(packets)
    }
}

#[async_trait]
impl VideoEncoder for MfVideoEncoder {
    async fn encode(&mut self, frame: CapturedFrame) -> Result<Vec<EncodedPacket>, OtomachiError> {
        self.encode_sync(&frame)
    }

    async fn drain(&mut self) -> Result<Vec<EncodedPacket>, OtomachiError> {
        self.drain_sync()
    }

    fn codec_config(&self) -> Option<&[u8]> {
        self.session.codec_config.as_deref()
    }
}
