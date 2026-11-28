//! One activated MFT, configured and streaming on one route.

use std::time::Duration;

use otomachi_common::OtomachiError;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Media::MediaFoundation::{
    ICodecAPI, IMFActivate, IMFMediaEventGenerator, IMFTransform, MF_SA_D3D11_AWARE,
    MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_END_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER,
};
use windows::core::Interface;

use crate::fault;
use crate::gpu::GpuPath;
use crate::inventory::Candidate;
use crate::ladder::Route;
use crate::mf::enc_err;
use crate::settings::EncoderSettings;

/// Owns an activated object: `ShutdownObject` calls `IMFShutdown`, which
/// asynchronous MFTs require, and `DetachObject` drops the cached instance so
/// a later activation creates a new one.
struct Activation(IMFActivate);

impl Drop for Activation {
    fn drop(&mut self) {
        release(&self.0);
    }
}

fn release(activate: &IMFActivate) {
    // SAFETY: best-effort teardown; harmless if nothing was activated.
    let _ = unsafe { activate.ShutdownObject() };
    // SAFETY: as above; not every activation object implements it.
    let _ = unsafe { activate.DetachObject() };
}

/// Wait between the end of streaming and the release of a hardware MFT. A
/// hardware MFT may still run a queued work item after streaming ends; one that
/// was released at once touched freed memory and killed the process (access
/// violation on an `RTWorkQ` thread). It is applied to every hardware MFT, not
/// to a list of vendors: it only costs time when an encoder is released.
/// Measured in ADR-031: 10 ms already avoided the crash; this keeps a margin.
const HARDWARE_RELEASE_SETTLE: Duration = Duration::from_millis(25);

/// How long to wait before releasing the MFT of `route`.
const fn settle_time(route: Route) -> Duration {
    if route.is_hardware() {
        HARDWARE_RELEASE_SETTLE
    } else {
        Duration::ZERO
    }
}

pub(crate) struct Session {
    pub(crate) settings: EncoderSettings,
    pub(crate) route: Route,
    // Field order matters: the transform and its interfaces are released before
    // `_activation` shuts the object down (declaration order).
    pub(super) transform: IMFTransform,
    /// Event source; `Some` only for asynchronous MFTs.
    pub(super) events: Option<IMFMediaEventGenerator>,
    pub(super) codec_api: Option<ICodecAPI>,
    /// `Some` only on the texture route.
    pub(super) gpu: Option<GpuPath>,
    pub(super) codec_config: Option<Vec<u8>>,
    /// True when the GOP could not be configured and keyframes are forced
    /// every `gop_frames` frames.
    pub(super) manual_gop: bool,
    pub(super) frame_index: u64,
    /// Input slots granted by `METransformNeedInput` and not yet used.
    pub(super) input_credits: u32,
    /// True while frames were submitted since the last drain.
    pub(super) pending_input: bool,
    settle: Duration,
    _activation: Activation,
}

/// Unlocks an asynchronous MFT and returns its event generator.
fn unlock_async(t: &IMFTransform) -> Result<Option<IMFMediaEventGenerator>, OtomachiError> {
    // SAFETY: attribute store of a valid transform; a missing store means a
    // synchronous MFT.
    let Ok(attrs) = (unsafe { t.GetAttributes() }) else {
        return Ok(None);
    };
    // SAFETY: read-only attribute query.
    let is_async = unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.is_ok_and(|v| v != 0);
    if !is_async {
        return Ok(None);
    }
    // SAFETY: documented unlock attribute, set before media types.
    unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) }
        .map_err(|e| enc_err("MF_TRANSFORM_ASYNC_UNLOCK", &e))?;
    // Asynchronous MFTs implement IMFMediaEventGenerator.
    t.cast()
        .map(Some)
        .map_err(|e| enc_err("IMFMediaEventGenerator", &e))
}

/// Gives the MFT the capture device, before any media type is set.
fn attach_device(t: &IMFTransform, gpu: &GpuPath) -> Result<(), OtomachiError> {
    // SAFETY: attribute query on a valid transform.
    let aware = unsafe { t.GetAttributes() }
        .and_then(|attrs| unsafe { attrs.GetUINT32(&MF_SA_D3D11_AWARE) })
        .is_ok_and(|v| v != 0);
    if !aware {
        return Err(OtomachiError::Encoding(
            "the MFT does not declare MF_SA_D3D11_AWARE".into(),
        ));
    }
    if fault::d3d_manager() {
        return Err(OtomachiError::Encoding("injected: SET_D3D_MANAGER".into()));
    }
    // SAFETY: the manager lives as long as `gpu`, and the MFT adds its own
    // reference.
    unsafe { t.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, gpu.manager_param()) }
        .map_err(|e| enc_err("SET_D3D_MANAGER", &e))
}

impl Session {
    /// Activates `candidate` and starts it on `route`. On failure everything is
    /// shut down: a rejected instance is never reused (a failed
    /// `SET_D3D_MANAGER` leaves it unusable).
    pub(super) fn open(
        candidate: &Candidate,
        route: Route,
        settings: EncoderSettings,
        device: Option<&ID3D11Device>,
    ) -> Result<Self, OtomachiError> {
        // SAFETY: activating a transform from a valid IMFActivate.
        let transform: IMFTransform = unsafe { candidate.activate.ActivateObject() }
            .inspect_err(|_| release(&candidate.activate))
            .map_err(|e| enc_err("ActivateObject", &e))?;
        let activation = Activation(candidate.activate.clone());
        let events = if route.is_hardware() {
            unlock_async(&transform)?
        } else {
            None
        };
        let gpu = match (route, device) {
            (Route::HardwareTexture, Some(device)) => {
                let gpu = GpuPath::new(device, settings.width, settings.height)?;
                attach_device(&transform, &gpu)?;
                Some(gpu)
            }
            (Route::HardwareTexture, None) => {
                return Err(OtomachiError::Encoding(
                    "the texture route needs a D3D11 device".into(),
                ));
            }
            _ => None,
        };
        let mut session = Self {
            settings,
            route,
            transform,
            events,
            codec_api: None,
            gpu,
            codec_config: None,
            manual_gop: false,
            frame_index: 0,
            input_credits: 0,
            pending_input: false,
            settle: settle_time(route),
            _activation: activation,
        };
        session.start_stream()?;
        Ok(session)
    }

    /// Configures the activated transform and starts streaming.
    fn start_stream(&mut self) -> Result<(), OtomachiError> {
        self.configure_codec_api();
        self.set_types()?;
        // SAFETY: simple message send on a configured MFT.
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
        }
        .map_err(|e| enc_err("BEGIN_STREAMING", &e))?;
        // SAFETY: as above.
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
        }
        .map_err(|e| enc_err("START_OF_STREAM", &e))?;
        self.refresh_codec_config();
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for message in [
            MFT_MESSAGE_NOTIFY_END_OF_STREAM,
            MFT_MESSAGE_NOTIFY_END_STREAMING,
        ] {
            // SAFETY: best-effort shutdown message on a valid MFT.
            let _ = unsafe { self.transform.ProcessMessage(message, 0) };
        }
        std::thread::sleep(self.settle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_hardware_transform_waits_before_release() {
        for route in [Route::HardwareTexture, Route::HardwareMemory] {
            assert_eq!(settle_time(route), HARDWARE_RELEASE_SETTLE);
        }
        assert_eq!(settle_time(Route::Software), Duration::ZERO);
    }
}
