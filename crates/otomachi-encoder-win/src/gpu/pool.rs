//! Which NV12 textures are free.
//!
//! `ProcessInput` lets an MFT keep the sample after it returns, and its output
//! packets do not tell which input it is done with. So a texture goes back to
//! the pool only when Media Foundation reports that nobody holds its sample any
//! more (`IMFTrackedSample::SetAllocator`, ADR-031).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use otomachi_common::OtomachiError;
use windows::Win32::Foundation::E_NOTIMPL;
use windows::Win32::Media::MediaFoundation::{
    IMFAsyncCallback, IMFAsyncCallback_Impl, IMFAsyncResult, IMFSample, MFCreateTrackedSample,
};
use windows::core::{Interface, Ref, implement};

use super::gpu_err;

#[derive(Default)]
struct FreeSlots(Mutex<VecDeque<usize>>);

impl FreeSlots {
    fn lock(&self) -> MutexGuard<'_, VecDeque<usize>> {
        // A panic cannot leave the queue half-updated: keep using it.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Returns one slot when its sample is released.
#[implement(IMFAsyncCallback)]
struct ReturnSlot {
    slot: usize,
    free: Arc<FreeSlots>,
}

impl IMFAsyncCallback_Impl for ReturnSlot_Impl {
    fn GetParameters(&self, _flags: *mut u32, _queue: *mut u32) -> windows::core::Result<()> {
        // The default work queue is fine.
        Err(E_NOTIMPL.into())
    }

    fn Invoke(&self, _result: Ref<'_, IMFAsyncResult>) -> windows::core::Result<()> {
        // Reuse a returned texture before asking the converter for an unused slot.
        self.free.lock().push_front(self.slot);
        Ok(())
    }
}

/// A fixed ceiling of texture slots. Reuse returned slots before unused ones.
pub(super) struct SlotPool {
    free: Arc<FreeSlots>,
    returns: Vec<IMFAsyncCallback>,
}

impl SlotPool {
    pub(super) fn new(size: usize) -> Self {
        let free = Arc::new(FreeSlots::default());
        free.lock().extend(0..size);
        let returns = (0..size)
            .map(|slot| {
                ReturnSlot {
                    slot,
                    free: Arc::clone(&free),
                }
                .into()
            })
            .collect();
        Self { free, returns }
    }

    /// A free slot, if any. The caller must give it back with
    /// [`Self::tracked_sample`] or [`Self::put_back`].
    pub(super) fn take(&self) -> Option<usize> {
        self.free.lock().pop_front()
    }

    /// Returns a slot that never reached a tracked sample.
    pub(super) fn put_back(&self, slot: usize) {
        self.free.lock().push_front(slot);
    }

    #[cfg(test)]
    pub(super) fn free_count(&self) -> usize {
        self.free.lock().len()
    }

    /// An empty sample that returns `slot` once its last reference is gone,
    /// whoever holds it (this crate or the MFT).
    pub(super) fn tracked_sample(&self, slot: usize) -> Result<IMFSample, OtomachiError> {
        // SAFETY: creating a tracked sample has no preconditions.
        let tracked =
            unsafe { MFCreateTrackedSample() }.map_err(|e| gpu_err("MFCreateTrackedSample", &e))?;
        let sample: IMFSample = tracked
            .cast()
            .map_err(|e| gpu_err("tracked IMFSample", &e))?;
        // SAFETY: the callback is a live COM object; the sample keeps a
        // reference to it until it fires.
        unsafe { tracked.SetAllocator(&self.returns[slot], None) }
            .map_err(|e| gpu_err("IMFTrackedSample::SetAllocator", &e))?;
        Ok(sample)
    }
}
