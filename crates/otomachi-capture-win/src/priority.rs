//! The capture's turn on a busy GPU (ADR-033). Without it Windows schedules the
//! capture, colour conversion and encode behind a game that uses the whole GPU.
//!
//! The process class is `HIGH`, never `REALTIME`: Sunshine documents encoder
//! freezes and driver crashes with `REALTIME` and hardware GPU scheduling
//! (`display_base.cpp`). `HIGH` needs no administrator rights.

use std::sync::Once;

use windows::Wdk::Graphics::Direct3D::{
    D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH, D3DKMTSetProcessSchedulingPriorityClass,
};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::core::Interface;

/// Highest relative GPU thread priority (`SetGPUThreadPriority`: -7 to 7).
const THREAD_PRIORITY: i32 = 7;

/// Set to leave the GPU priority untouched, to compare with and without it.
const DISABLE_VARIABLE: &str = "OTOMACHI_NO_GPU_PRIORITY";

/// Raises the process on the GPU scheduler, once.
fn raise_process() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: returns a pseudo handle; it cannot fail.
        let process = unsafe { GetCurrentProcess() };
        // SAFETY: the handle of this process and a documented class.
        let status = unsafe {
            D3DKMTSetProcessSchedulingPriorityClass(process, D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH)
        };
        if status.is_ok() {
            tracing::info!("GPU scheduling priority: high");
        } else {
            tracing::warn!(
                status = format_args!("{:#010x}", status.0),
                "GPU scheduling priority not raised"
            );
        }
    });
}

/// Raises the GPU priority of the capture process and of `device`'s work.
/// Failing only costs smoothness under load, so it is logged and ignored.
pub(crate) fn raise(device: &ID3D11Device) {
    if std::env::var_os(DISABLE_VARIABLE).is_some() {
        return;
    }
    raise_process();
    let result = device.cast::<IDXGIDevice>().and_then(|dxgi| {
        // SAFETY: valid DXGI device and a priority inside the documented range.
        unsafe { dxgi.SetGPUThreadPriority(THREAD_PRIORITY) }
    });
    if let Err(error) = result {
        tracing::warn!(%error, "GPU thread priority not raised");
    }
}
