//! Conversion and encoding apart, for the benchmark's stage breakdown
//! (ADR-044). The app's own recording never calls them.

use std::time::Duration;

use otomachi_common::OtomachiError;
use otomachi_encoder::EncodedPacket;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

use super::MfVideoEncoder;

/// An NV12 picture converted once, to encode again and again.
pub struct PreparedFrame(pub(crate) ID3D11Texture2D);

impl MfVideoEncoder {
    /// Converts `src` as [`Self::encode_gpu`] does and submits the work to the
    /// GPU, without encoding it.
    ///
    /// # Errors
    /// As [`Self::encode_gpu`].
    pub fn convert_gpu(
        &mut self,
        src: &ID3D11Texture2D,
        crop_w: u32,
        crop_h: u32,
    ) -> Result<(), OtomachiError> {
        self.session.convert_only(src, crop_w, crop_h)
    }

    /// Converts `src` into a texture kept for [`Self::encode_prepared`]. It
    /// takes one texture of the pool for good.
    ///
    /// # Errors
    /// As [`Self::encode_gpu`].
    pub fn prepare_gpu(
        &mut self,
        src: &ID3D11Texture2D,
        crop_w: u32,
        crop_h: u32,
    ) -> Result<PreparedFrame, OtomachiError> {
        self.session.prepare(src, crop_w, crop_h).map(PreparedFrame)
    }

    /// Encodes a prepared picture: no capture and no conversion.
    ///
    /// # Errors
    /// Any Media Foundation failure.
    pub fn encode_prepared(
        &mut self,
        frame: &PreparedFrame,
        pts_ns: i64,
        duration: Duration,
    ) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let duration = self.duration_or_frame(duration);
        self.session.encode_converted(&frame.0, pts_ns, duration)
    }
}
