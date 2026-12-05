//! Adapter budgets stay separate from process memory counters.
#![allow(unsafe_code, reason = "Direct3D and DXGI diagnostics")]

use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dxgi::{
    DXGI_MEMORY_SEGMENT_GROUP, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
    DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3, IDXGIDevice,
};
use windows::core::Interface;

pub fn log_graphics_budget(device: &ID3D11Device) {
    let Ok(dxgi) = device.cast::<IDXGIDevice>() else {
        return;
    };
    // SAFETY: queries the adapter of a live device.
    let Ok(adapter) =
        unsafe { dxgi.GetAdapter() }.and_then(|adapter| adapter.cast::<IDXGIAdapter3>())
    else {
        return;
    };
    for (segment, label) in [
        (DXGI_MEMORY_SEGMENT_GROUP_LOCAL, "local"),
        (DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, "non_local"),
    ] {
        log_segment(&adapter, segment, label);
    }
}

fn log_segment(adapter: &IDXGIAdapter3, segment: DXGI_MEMORY_SEGMENT_GROUP, label: &str) {
    let mut memory = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    // SAFETY: node zero is the default node; memory is a live output struct.
    let result = unsafe { adapter.QueryVideoMemoryInfo(0, segment, &raw mut memory) };
    if result.is_ok() {
        tracing::info!(
            pid = std::process::id(),
            segment = label,
            usage_bytes = memory.CurrentUsage,
            budget_bytes = memory.Budget,
            reservation_bytes = memory.CurrentReservation,
            "graphics memory budget"
        );
    }
}

/// Writes diagnostics to the debugger output on machines with Graphics Tools.
#[cfg(debug_assertions)]
pub fn report_live_graphics(device: Option<ID3D11Device>) {
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_RLDO_DETAIL, D3D11_RLDO_IGNORE_INTERNAL, ID3D11Debug,
    };
    use windows::Win32::Graphics::Dxgi::{
        DXGI_DEBUG_ALL, DXGI_DEBUG_RLO_DETAIL, DXGI_DEBUG_RLO_IGNORE_INTERNAL,
        DXGIGetDebugInterface1, IDXGIDebug,
    };

    if let Some(debug) = device
        .as_ref()
        .and_then(|dev| dev.cast::<ID3D11Debug>().ok())
    {
        // SAFETY: debug still owns a reference to the device being inspected.
        let _ = unsafe {
            debug.ReportLiveDeviceObjects(D3D11_RLDO_DETAIL | D3D11_RLDO_IGNORE_INTERNAL)
        };
    }
    drop(device);
    // SAFETY: plain factory query; this interface may not be installed.
    let Ok(debug) = (unsafe { DXGIGetDebugInterface1::<IDXGIDebug>(0) }) else {
        return;
    };
    // SAFETY: asks the retrieved debug interface for its live object report.
    let _ = unsafe {
        debug.ReportLiveObjects(
            DXGI_DEBUG_ALL,
            DXGI_DEBUG_RLO_DETAIL | DXGI_DEBUG_RLO_IGNORE_INTERNAL,
        )
    };
}
