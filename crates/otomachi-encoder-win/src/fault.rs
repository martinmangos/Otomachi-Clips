//! Test-only fault injection for the GPU frame path (ADR-026, fallback tests).
//!
//! Inert unless the `fault-injection` feature is on: the checks are `cfg!`
//! constants, so release builds never read the flags. Tests that set a fault
//! must run serialized (the flags are process-global).

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

static D3D_MANAGER: AtomicBool = AtomicBool::new(false);
static VIDEO_PROCESSOR: AtomicBool = AtomicBool::new(false);
/// Calls of `encode_gpu` left before it fails; negative = off.
static ENCODE_GPU_LEFT: AtomicI64 = AtomicI64::new(-1);

/// A failure to force.
#[cfg(feature = "fault-injection")]
#[derive(Debug, Clone, Copy)]
pub enum Fault {
    /// The MFT rejects `MFT_MESSAGE_SET_D3D_MANAGER`.
    D3dManager,
    /// Creating the video processor fails.
    VideoProcessor,
    /// `encode_gpu` fails on call number `n + 1`.
    EncodeGpuAfter(u32),
}

/// Arms `fault` (and disarms the others).
#[cfg(feature = "fault-injection")]
pub fn inject(fault: Fault) {
    clear();
    match fault {
        Fault::D3dManager => D3D_MANAGER.store(true, Ordering::SeqCst),
        Fault::VideoProcessor => VIDEO_PROCESSOR.store(true, Ordering::SeqCst),
        Fault::EncodeGpuAfter(n) => ENCODE_GPU_LEFT.store(i64::from(n), Ordering::SeqCst),
    }
}

/// Disarms every fault.
#[cfg(feature = "fault-injection")]
pub fn clear() {
    D3D_MANAGER.store(false, Ordering::SeqCst);
    VIDEO_PROCESSOR.store(false, Ordering::SeqCst);
    ENCODE_GPU_LEFT.store(-1, Ordering::SeqCst);
}

pub(crate) fn d3d_manager() -> bool {
    cfg!(feature = "fault-injection") && D3D_MANAGER.load(Ordering::SeqCst)
}

pub(crate) fn video_processor() -> bool {
    cfg!(feature = "fault-injection") && VIDEO_PROCESSOR.load(Ordering::SeqCst)
}

pub(crate) fn encode_gpu() -> bool {
    cfg!(feature = "fault-injection") && ENCODE_GPU_LEFT.fetch_sub(1, Ordering::SeqCst) == 0
}
