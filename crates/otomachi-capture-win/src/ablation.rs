//! Controls the benchmark uses to take the capture apart stage by stage
//! (ADR-044). The app's own recording never calls them.

use super::*;

/// The adapter with the LUID `id`.
fn adapter_by_id(id: AdapterId) -> Result<IDXGIAdapter, OtomachiError> {
    // SAFETY: creating a factory has no preconditions.
    let factory: IDXGIFactory6 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| cap_err("CreateDXGIFactory1", e))?;
    for index in 0.. {
        // SAFETY: an out-of-range index returns an error, which ends the loop.
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
            break;
        };
        // SAFETY: plain query on a valid adapter.
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if desc.AdapterLuid.HighPart == id.high && desc.AdapterLuid.LowPart == id.low {
            return adapter.cast().map_err(|e| cap_err("IDXGIAdapter", e));
        }
    }
    Err(OtomachiError::Device(format!("no adapter with LUID {id}")))
}

impl WgcCapture {
    /// Captures on the GPU Windows prefers for saving power instead of the
    /// process's default one, from the next `start` (ADR-045). On a hybrid
    /// PC it is the one that drives the laptop's screen in its usual setup.
    pub const fn use_power_saving_gpu(&mut self) {
        self.power_saving_gpu = true;
    }

    /// Captures on `adapter` (the process's default one when `None`) from the
    /// next `start`. Windows copies what the capture shows between adapters
    /// when it is drawn on another one (ADR-054).
    pub const fn use_adapter(&mut self, adapter: Option<AdapterId>) {
        self.adapter = adapter;
    }

    /// The adapter to capture on; `None`: the default one.
    pub(super) fn chosen_adapter(&self) -> Result<Option<IDXGIAdapter>, OtomachiError> {
        if let Some(id) = self.adapter {
            return adapter_by_id(id).map(Some);
        }
        if !self.power_saving_gpu {
            return Ok(None);
        }
        // SAFETY: creating a factory has no preconditions.
        let factory: IDXGIFactory6 =
            unsafe { CreateDXGIFactory1() }.map_err(|e| cap_err("CreateDXGIFactory1", e))?;
        // SAFETY: plain enumeration on a live factory.
        unsafe { factory.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_MINIMUM_POWER) }
            .map(Some)
            .map_err(|e| cap_err("EnumAdapterByGpuPreference", e))
    }

    /// Gives every GPU frame back to Windows now: what a capture costs when
    /// nothing keeps or reads its frames.
    pub fn release_gpu_frames(&mut self) {
        if let Some(s) = self.session.as_mut() {
            s.gpu_slot = None;
            s.gpu_prev = None;
            if let Some(frame) = s.small_change.take() {
                self.journal.let_go(&frame);
                let _ = frame.Close();
            }
        }
    }

    /// Asks Windows for one frame each `interval` from now on, whatever
    /// arrives: nearly no capture work while the session stays open.
    pub fn freeze_delivery(&mut self, interval: Duration) {
        let ticks = i64::try_from(interval.as_nanos() / 100).unwrap_or(i64::MAX);
        self.delivery.freeze(ticks);
        if let Some(s) = self.session.as_ref() {
            session::set_update_interval(&s.session, ticks);
        }
    }

    /// Frames Windows has handed to this capture, wanted or not.
    #[must_use]
    pub const fn deliveries(&self) -> u64 {
        self.delivery.total()
    }
}
