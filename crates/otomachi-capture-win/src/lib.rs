//! Windows Graphics Capture (WGC) implementation of the `Capture` trait.
//!
//! The whole crate is Windows-only; on other platforms it compiles empty.

// The WGC / Direct3D11 / Win32 APIs are COM-based and require `unsafe` calls.
// Every unsafe block carries a `// SAFETY:` comment.
#![allow(unsafe_code)]
#![cfg(windows)]

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use otomachi_capture::{Capture, CapturedFrame};
use otomachi_common::{CaptureSource, FrameMeta, OtomachiError};
use tracing::{debug, info, warn};
use windows::{
    Foundation::{Metadata::ApiInformation, TimeSpan, TypedEventHandler},
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureAccess,
            GraphicsCaptureAccessKind, GraphicsCaptureItem, GraphicsCaptureSession,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Devices::Display::{
            DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
            DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
            GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
        },
        Foundation::{CloseHandle, HMODULE, HWND, LPARAM, RECT, SetLastError, WIN32_ERROR},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN},
            Direct3D11::{
                D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_FLAG,
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ,
                D3D11_MAPPED_SUBRESOURCE, D3D11_RESOURCE_MISC_GDI_COMPATIBLE, D3D11_SDK_VERSION,
                D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11CreateDevice,
                ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
            },
            Dxgi::{
                Common::{
                    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY,
                    DXGI_MODE_ROTATION_UNSPECIFIED,
                },
                CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT,
                DXGI_ERROR_WAS_STILL_DRAWING, DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter, IDXGIDevice,
                IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource, IDXGISurface1,
            },
            Gdi::{
                DEVMODEW, DeleteObject, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors,
                EnumDisplaySettingsW, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONULL,
                MONITORINFOEXW, MonitorFromWindow,
            },
        },
        System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
            RO_INIT_MULTITHREADED, RoInitialize,
        },
        UI::WindowsAndMessaging::{
            CURSOR_SHOWING, CURSORINFO, DI_NORMAL, DrawIconEx, EnumWindows, GetCursorInfo,
            GetForegroundWindow, GetIconInfo, GetWindowRect, GetWindowTextW,
            GetWindowThreadProcessId, HICON, ICONINFO, IsIconic, IsWindow, IsWindowVisible,
        },
    },
    core::{BOOL, IInspectable, Interface, PCWSTR, PWSTR, factory, h},
};

/// D3D11 types a GPU frame consumer needs, so callers need no `windows` dependency.
pub use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device as D3d11Device, ID3D11Texture2D as D3d11Texture,
};

/// WGC frame pool depth: 2 loses grid slots at 120 fps (ADR-027).
const FRAME_POOL_SIZE: i32 = 4;
/// Maximum time `next_frame` waits for a new frame before failing.
const FRAME_TIMEOUT: Duration = Duration::from_secs(1);
/// Polling interval while waiting for a frame.
const POLL_INTERVAL: Duration = Duration::from_millis(2);
/// Bound on the synchronous WinRT `Close()` calls in `stop()` (ADR-030).
const WGC_CLOSE_TIMEOUT: Duration = Duration::from_secs(3);

/// Refresh rate in Hz of the primary display mode, if Windows reports one.
#[must_use]
pub fn display_refresh_hz() -> Option<f64> {
    let mut mode = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: `mode` is a valid DEVMODEW with `dmSize` set.
    let ok = unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut mode) }.as_bool();
    // 0 and 1 mean "hardware default".
    (ok && mode.dmDisplayFrequency > 1).then(|| f64::from(mode.dmDisplayFrequency))
}

/// RAII guard that requests 1 ms system timer resolution (`timeBeginPeriod`).
///
/// Without it, `tokio::time::sleep` and timeouts on Windows have ~15.6 ms
/// granularity, which caps polling-based capture/pacing well below 60 fps.
pub struct HighResTimer(());

impl HighResTimer {
    /// Requests 1 ms timer resolution until the guard is dropped.
    #[must_use]
    pub fn begin() -> Self {
        // SAFETY: timeBeginPeriod has no pointer arguments; balanced in Drop.
        let _ = unsafe { windows::Win32::Media::timeBeginPeriod(1) };
        Self(())
    }
}

impl Drop for HighResTimer {
    fn drop(&mut self) {
        // SAFETY: matches the timeBeginPeriod(1) call made in `begin`.
        let _ = unsafe { windows::Win32::Media::timeEndPeriod(1) };
    }
}

fn cap_err(context: &str, e: impl std::fmt::Display) -> OtomachiError {
    OtomachiError::Capture(format!("{context}: {e}"))
}

// ---------------------------------------------------------------------------
// Enumeration
// ---------------------------------------------------------------------------

/// Information about a connected display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayInfo {
    /// Index in the list returned by [`enumerate_monitors`].
    pub id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
    /// Monitor name from its EDID (e.g. "LG ULTRAGEAR"); `None` if Windows has none.
    pub friendly_name: Option<String>,
    /// Current refresh rate in Hz, if Windows reports one.
    pub refresh_hz: Option<u32>,
}

impl DisplayInfo {
    /// "Pantalla 1 — LG ULTRAGEAR" (just "Pantalla 1" without an EDID name).
    #[must_use]
    pub fn title(&self) -> String {
        let mut out = format!("Pantalla {}", self.id + 1);
        if let Some(name) = self.friendly_name.as_deref().filter(|n| !n.is_empty()) {
            out.push_str(" — ");
            out.push_str(name);
        }
        out
    }

    /// UI label: "Pantalla 1 — LG ULTRAGEAR · Principal · 1920×1080 @ 144 Hz".
    #[must_use]
    pub fn label(&self) -> String {
        let mut out = self.title();
        if self.primary {
            out.push_str(" · Principal");
        }
        out.push_str(&format!(" · {}×{}", self.width, self.height));
        if let Some(hz) = self.refresh_hz {
            out.push_str(&format!(" @ {hz} Hz"));
        }
        out
    }
}

/// Information about a visible top-level window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub pid: u32,
}

fn monitor_handles() -> Vec<isize> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the pointer to the Vec passed below, alive during the call.
        let v = unsafe { &mut *(data.0 as *mut Vec<isize>) };
        v.push(m.0 as isize);
        BOOL(1)
    }
    let mut handles: Vec<isize> = Vec::new();
    // SAFETY: the callback only dereferences the Vec pointer, valid for the whole call.
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(cb),
            LPARAM(&mut handles as *mut Vec<isize> as isize),
        );
    }
    handles
}

fn monitor_info(handle: isize, id: u32) -> Result<DisplayInfo, OtomachiError> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `info` is a properly sized MONITORINFOEXW with cbSize set.
    let ok = unsafe {
        GetMonitorInfoW(
            HMONITOR(handle as *mut _),
            &mut info as *mut MONITORINFOEXW as *mut _,
        )
    };
    if !ok.as_bool() {
        return Err(cap_err("GetMonitorInfoW", "failed"));
    }
    let r = info.monitorInfo.rcMonitor;
    let len = info
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDevice.len());
    let name = String::from_utf16_lossy(&info.szDevice[..len]);
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: `szDevice` is NUL-terminated and `mode` has `dmSize` set.
    let ok = unsafe {
        EnumDisplaySettingsW(
            PCWSTR(info.szDevice.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut mode,
        )
    }
    .as_bool();
    Ok(DisplayInfo {
        id,
        friendly_name: friendly_names()
            .into_iter()
            .find(|(g, _)| *g == name)
            .map(|(_, f)| f),
        // 0 and 1 mean "hardware default".
        refresh_hz: (ok && mode.dmDisplayFrequency > 1).then_some(mode.dmDisplayFrequency),
        name,
        width: (r.right - r.left).max(0) as u32,
        height: (r.bottom - r.top).max(0) as u32,
        // MONITORINFOF_PRIMARY == 1
        primary: info.monitorInfo.dwFlags & 1 != 0,
    })
}

/// (GDI device name, EDID friendly name) of every active monitor, via
/// `QueryDisplayConfig`. Empty when the query fails.
fn friendly_names() -> Vec<(String, String)> {
    fn text(buf: &[u16]) -> String {
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n])
    }
    let (mut np, mut nm) = (0u32, 0u32);
    // SAFETY: out-pointers to locals; the buffers below are sized by the first call.
    unsafe {
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).0 != 0 {
            return Vec::new();
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![Default::default(); nm as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut np,
            paths.as_mut_ptr(),
            &mut nm,
            modes.as_mut_ptr(),
            None,
        )
        .0 != 0
        {
            return Vec::new();
        }
        paths[..np as usize]
            .iter()
            .filter_map(|p| {
                let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
                src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
                src.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
                src.header.adapterId = p.sourceInfo.adapterId;
                src.header.id = p.sourceInfo.id;
                if DisplayConfigGetDeviceInfo(&mut src.header) != 0 {
                    return None;
                }
                let mut dst = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
                dst.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
                dst.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
                dst.header.adapterId = p.targetInfo.adapterId;
                dst.header.id = p.targetInfo.id;
                if DisplayConfigGetDeviceInfo(&mut dst.header) != 0 {
                    return None;
                }
                let friendly = text(&dst.monitorFriendlyDeviceName);
                (!friendly.is_empty()).then(|| (text(&src.viewGdiDeviceName), friendly))
            })
            .collect()
    }
}

/// Lists connected monitors. `DisplayInfo::id` is the index in this list.
pub fn enumerate_monitors() -> Result<Vec<DisplayInfo>, OtomachiError> {
    monitor_handles()
        .into_iter()
        .enumerate()
        .map(|(i, h)| monitor_info(h, i as u32))
        .collect()
}

/// Lists visible top-level windows that have a non-empty title.
pub fn enumerate_windows() -> Result<Vec<WindowInfo>, OtomachiError> {
    unsafe extern "system" fn cb(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` points to the Vec passed below, alive during the call.
        let v = unsafe { &mut *(data.0 as *mut Vec<WindowInfo>) };
        // SAFETY: plain Win32 queries on a handle supplied by EnumWindows.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return BOOL(1);
            }
            let mut buf = [0u16; 512];
            let n = GetWindowTextW(hwnd, &mut buf);
            if n <= 0 {
                return BOOL(1);
            }
            let title = String::from_utf16_lossy(&buf[..n as usize]);
            if title.trim().is_empty() {
                return BOOL(1);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            v.push(WindowInfo {
                hwnd: hwnd.0 as isize,
                title,
                pid,
            });
        }
        BOOL(1)
    }
    let mut out: Vec<WindowInfo> = Vec::new();
    // MSDN: before calling EnumWindows, an application must call SetLastError(0).
    // If EnumWindows returns 0 but GetLastError() is 0, the enumeration simply completed.
    // In multi-threaded test runs, user32 can occasionally report transient errors
    // (e.g. ERROR_SEM_NOT_FOUND 0x800700BB); retry briefly if that happens.
    let mut last_err = None;
    for attempt in 0..3 {
        out.clear();
        unsafe {
            SetLastError(WIN32_ERROR(0));
        }
        // SAFETY: the callback only dereferences the Vec pointer, valid for the call.
        let res =
            unsafe { EnumWindows(Some(cb), LPARAM(&mut out as *mut Vec<WindowInfo> as isize)) };
        match res {
            Ok(()) => return Ok(out),
            Err(e) if e.code().0 == 0 => return Ok(out),
            Err(e) => {
                last_err = Some(e);
                if attempt < 2 {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }
    if let Some(e) = last_err {
        return Err(cap_err("EnumWindows", e));
    }
    Ok(out)
}

/// Area in pixels of a window that can be captured right now: visible, not
/// minimized and with a non-empty rectangle. `None` otherwise.
fn window_area(hwnd: isize) -> Option<u64> {
    let hwnd = HWND(hwnd as *mut _);
    // SAFETY: plain Win32 queries on a handle from EnumWindows; a stale handle
    // only makes these calls fail.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut r = RECT::default();
        GetWindowRect(hwnd, &mut r).ok()?;
        let w = (r.right - r.left).max(0) as u64;
        let h = (r.bottom - r.top).max(0) as u64;
        (w * h > 0).then_some(w * h)
    }
}

/// Picks the main window of `pid`: the candidate with the largest area for
/// which `area` returns `Some`. Ties keep the one enumerated last.
fn select_main_window(
    pid: u32,
    windows: &[WindowInfo],
    area: impl Fn(isize) -> Option<u64>,
) -> Option<WindowInfo> {
    windows
        .iter()
        .filter(|w| w.pid == pid)
        .filter_map(|w| area(w.hwnd).map(|a| (a, w)))
        .max_by_key(|(a, _)| *a)
        .map(|(_, w)| w.clone())
}

/// The process now has a different main window than the one bound. `None`
/// (e.g. minimized) is not a replacement: recovery would loop on it.
fn window_replaced(bound: isize, current_main: Option<isize>) -> bool {
    current_main.is_some_and(|h| h != bound)
}

/// Main visible window of a process, used for `CaptureSource::Application`.
fn main_window_of_pid(pid: u32) -> Result<WindowInfo, OtomachiError> {
    let windows = enumerate_windows()?;
    select_main_window(pid, &windows, window_area)
        .ok_or_else(|| OtomachiError::Device(format!("no visible window for pid {pid}")))
}

fn find_window(name: &str) -> Result<WindowInfo, OtomachiError> {
    let windows = enumerate_windows()?;
    let lower = name.to_lowercase();
    windows
        .iter()
        .find(|w| w.title == name)
        .or_else(|| {
            windows
                .iter()
                .find(|w| w.title.to_lowercase().contains(&lower))
        })
        .cloned()
        .ok_or_else(|| OtomachiError::Device(format!("window not found: {name}")))
}

/// Executable file name (e.g. `game.exe`) of a process, if it can be queried.
pub fn exe_name_of_pid(pid: u32) -> Option<String> {
    // SAFETY: the handle is closed below; the buffer outlives the call and `len`
    // holds its capacity in UTF-16 units.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let res =
            QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        res.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/']).next().map(str::to_string)
    }
}

/// Whether `exe` (a file name, with or without `.exe`, any case) names `candidate`.
fn exe_matches(candidate: &str, exe: &str) -> bool {
    let norm = |s: &str| s.trim().to_lowercase().trim_end_matches(".exe").to_string();
    norm(candidate) == norm(exe)
}

/// PID of the process named `exe` that owns the largest capturable window.
///
/// # Errors
/// `Device` when no running process with that name has a capturable window.
pub fn pid_of_exe(exe: &str) -> Result<u32, OtomachiError> {
    let windows = enumerate_windows()?;
    let mut best: Option<(u64, u32)> = None;
    for w in &windows {
        if !exe_name_of_pid(w.pid).is_some_and(|n| exe_matches(&n, exe)) {
            continue;
        }
        if let Some(a) = window_area(w.hwnd) {
            if best.is_none_or(|(b, _)| a >= b) {
                best = Some((a, w.pid));
            }
        }
    }
    best.map(|(_, pid)| pid)
        .ok_or_else(|| OtomachiError::Device(format!("no visible window for process {exe}")))
}

/// True when `win` covers the whole of `mon`.
fn covers(win: RECT, mon: RECT) -> bool {
    win.left <= mon.left && win.top <= mon.top && win.right >= mon.right && win.bottom >= mon.bottom
}

/// PID of the foreground window when it covers its whole monitor (a game in
/// fullscreen or borderless), ignoring the desktop shell. `None` otherwise.
#[must_use]
pub fn foreground_fullscreen_pid() -> Option<u32> {
    // SAFETY: plain Win32 queries; a stale handle only makes them fail.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
        if monitor.0.is_null() {
            return None;
        }
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(monitor, &mut info as *mut MONITORINFOEXW as *mut _).as_bool() {
            return None;
        }
        let mut r = RECT::default();
        GetWindowRect(hwnd, &mut r).ok()?;
        if !covers(r, info.monitorInfo.rcMonitor) {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let shell = exe_name_of_pid(pid).is_some_and(|n| exe_matches(&n, "explorer"));
        (pid != 0 && !shell).then_some(pid)
    }
}

// ---------------------------------------------------------------------------
// Capture
// ---------------------------------------------------------------------------

struct Staging {
    texture: ID3D11Texture2D,
    width: u32,
    height: u32,
}

/// Newest captured frame kept on the GPU (BGRA, shader-readable).
struct GpuSlot {
    texture: ID3D11Texture2D,
    width: u32,
    height: u32,
}

/// The latest frame of a capture in GPU mode; see [`WgcCapture::gpu_frame`].
#[derive(Clone)]
pub struct GpuFrame {
    pub texture: ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
}

struct Session {
    device: IDirect3DDevice,
    d3d_device: ID3D11Device,
    context: ID3D11DeviceContext,
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    pool_size: SizeInt32,
    staging: Option<Staging>,
    /// Staging texture of the non-blocking readback (`request_gpu_readback`).
    readback: Option<Staging>,
    /// A `CopyResource` into `readback` is waiting to be collected.
    readback_pending: bool,
    gpu_slot: Option<GpuSlot>,
    /// Set by `GraphicsCaptureItem.Closed` (the captured window went away).
    closed: Arc<AtomicBool>,
    /// Captured window, when the source is one: `Closed` does not always fire
    /// (e.g. killed process), so its existence is polled too.
    hwnd: Option<isize>,
    /// Last device/window health check in `try_grab` (throttled to 1 Hz).
    last_health: Instant,
    /// DXGI Desktop Duplication backend (ADR-031). When set, the WGC pool and
    /// session above exist but are never started, so no capture border appears.
    dxgi: Option<Dxgi>,
}

/// DXGI Desktop Duplication state of a monitor capture.
struct Dxgi {
    output: IDXGIOutput1,
    /// `None` after `DXGI_ERROR_ACCESS_LOST` until it can be recreated.
    dup: Option<IDXGIOutputDuplication>,
    /// Desktop coordinates of the output, the origin of the cursor position.
    rect: RECT,
    /// GDI-compatible copy of the desktop texture the cursor is drawn on.
    gdi: Option<ID3D11Texture2D>,
}

fn open_duplication(
    output: &IDXGIOutput1,
    device: &ID3D11Device,
) -> Result<IDXGIOutputDuplication, OtomachiError> {
    // SAFETY: valid output and device; failures (e.g. UNSUPPORTED on hybrid GPUs) are returned.
    unsafe { output.DuplicateOutput(device) }.map_err(|e| cap_err("DuplicateOutput", e))
}

/// Duplicates the output of `monitor` on the adapter of `device`.
fn setup_dxgi(device: &ID3D11Device, monitor: HMONITOR) -> Result<Dxgi, OtomachiError> {
    let dxgi: IDXGIDevice = device.cast().map_err(|e| cap_err("cast IDXGIDevice", e))?;
    // SAFETY: plain DXGI queries on a valid device.
    let adapter = unsafe { dxgi.GetAdapter() }.map_err(|e| cap_err("GetAdapter", e))?;
    let (output, rect) = (0..)
        .map_while(|i| unsafe { adapter.EnumOutputs(i) }.ok())
        .find_map(|o| {
            let d = unsafe { o.GetDesc() }.ok()?;
            (d.Monitor == monitor).then_some((o, d.DesktopCoordinates))
        })
        .ok_or_else(|| cap_err("DXGI", "monitor not on the capture device's adapter"))?;
    let output: IDXGIOutput1 = output.cast().map_err(|e| cap_err("cast IDXGIOutput1", e))?;
    let dup = open_duplication(&output, device)?;
    // SAFETY: plain getter on a valid duplication.
    let desc = unsafe { dup.GetDesc() };
    // shortcut: rotated monitors not handled for cursor/frame orientation, upgrade if reported
    if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY
        && desc.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED
    {
        warn!("DXGI capture of a rotated monitor: orientation is not corrected");
    }
    Ok(Dxgi {
        output,
        dup: Some(dup),
        rect,
        gdi: None,
    })
}

/// QPC ticks to the 100 ns units of `SystemRelativeTime`.
fn qpc_to_100ns(ticks: i64) -> i64 {
    let mut freq = 0i64;
    // SAFETY: valid out-pointer.
    let _ = unsafe { QueryPerformanceFrequency(&mut freq) };
    i64::try_from(i128::from(ticks) * 10_000_000 / i128::from(freq.max(1))).unwrap_or(i64::MAX)
}

/// DXGI does not composite the pointer: copies `desktop` into a GDI-compatible
/// texture and draws the cursor on it. Never fails; on any error the plain
/// desktop texture is returned.
fn draw_cursor_on_copy(s: &mut Session, desktop: &ID3D11Texture2D) -> ID3D11Texture2D {
    let Some(d) = s.dxgi.as_mut() else {
        return desktop.clone();
    };
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: `desc` is a valid out-pointer.
    unsafe { desktop.GetDesc(&mut desc) };
    let mut size = D3D11_TEXTURE2D_DESC::default();
    if let Some(t) = &d.gdi {
        // SAFETY: valid out-pointer.
        unsafe { t.GetDesc(&mut size) };
    }
    if d.gdi.is_none() || size.Width != desc.Width || size.Height != desc.Height {
        let sd = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_GDI_COMPATIBLE.0 as u32,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            ..desc
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        // SAFETY: valid descriptor and out-pointer.
        if let Err(e) = unsafe { s.d3d_device.CreateTexture2D(&sd, None, Some(&mut tex)) } {
            debug!("GDI cursor texture failed: {e}");
            return desktop.clone();
        }
        d.gdi = tex;
    }
    let Some(gdi) = d.gdi.clone() else {
        return desktop.clone();
    };
    // SAFETY: both textures are valid and share size/format.
    unsafe { s.context.CopyResource(&gdi, desktop) };
    if let Err(e) = draw_cursor(&gdi, d.rect.left, d.rect.top) {
        debug!("cursor not drawn: {e}");
    }
    gdi
}

fn draw_cursor(tex: &ID3D11Texture2D, left: i32, top: i32) -> windows::core::Result<()> {
    let surface: IDXGISurface1 = tex.cast()?;
    let mut ci = CURSORINFO {
        cbSize: u32::try_from(std::mem::size_of::<CURSORINFO>()).unwrap_or(0),
        ..Default::default()
    };
    // SAFETY: `ci.cbSize` is set; the cursor and icon handles are system-owned.
    unsafe { GetCursorInfo(&mut ci) }?;
    if ci.flags.0 & CURSOR_SHOWING.0 == 0 {
        return Ok(());
    }
    let mut ii = ICONINFO::default();
    // SAFETY: valid cursor handle and out-pointer; the bitmaps are deleted below.
    unsafe { GetIconInfo(HICON(ci.hCursor.0), &mut ii) }?;
    // SAFETY: GetDC/ReleaseDC are paired on every path after a successful GetDC.
    let drawn = unsafe {
        surface.GetDC(false).and_then(|hdc| {
            let r = DrawIconEx(
                hdc,
                ci.ptScreenPos.x - left - i32::try_from(ii.xHotspot).unwrap_or(0),
                ci.ptScreenPos.y - top - i32::try_from(ii.yHotspot).unwrap_or(0),
                HICON(ci.hCursor.0),
                0,
                0,
                0,
                None,
                DI_NORMAL,
            );
            let _ = surface.ReleaseDC(None);
            r
        })
    };
    // SAFETY: bitmaps returned by GetIconInfo belong to the caller.
    unsafe {
        if !ii.hbmMask.is_invalid() {
            let _ = DeleteObject(ii.hbmMask.into());
        }
        if !ii.hbmColor.is_invalid() {
            let _ = DeleteObject(ii.hbmColor.into());
        }
    }
    drawn
}

// SAFETY: the frame pool is free-threaded and the D3D11 device/context are only
// ever used through `&mut WgcCapture`, so access is serialized and never concurrent.
unsafe impl Send for Session {}
// SAFETY: see above; no `&self` method touches the COM objects.
unsafe impl Sync for Session {}

/// Sessions handed to the closer thread and not closed yet.
static PENDING_CLOSES: AtomicUsize = AtomicUsize::new(0);

/// Process-wide thread that runs `Close()` (which can hang, see `stop`), so a
/// stuck close leaks one thread at most instead of one per pipeline restart.
fn closer() -> &'static std::sync::mpsc::Sender<(Session, std::sync::mpsc::Sender<()>)> {
    static CLOSER: OnceLock<std::sync::mpsc::Sender<(Session, std::sync::mpsc::Sender<()>)>> =
        OnceLock::new();
    CLOSER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<(Session, std::sync::mpsc::Sender<()>)>();
        std::thread::Builder::new()
            .name("wgc-closer".into())
            .spawn(move || {
                for (s, done) in rx {
                    let _ = s.session.Close();
                    let _ = s.pool.Close();
                    drop(s.item);
                    PENDING_CLOSES.fetch_sub(1, Ordering::SeqCst);
                    let _ = done.send(());
                }
            })
            .expect("spawn wgc-closer thread");
        tx
    })
}

/// Counters for the GPU → CPU copy path (`CopyResource` + `Map` + row copy).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyStats {
    /// Frames copied since the capture was created.
    pub frames: u64,
    /// Total time spent copying those frames. `Map` waits for the GPU, so this
    /// is the real per-frame cost seen by the pipeline.
    pub total: Duration,
}

impl CopyStats {
    /// Mean copy time per frame, or zero when no frame was copied yet.
    #[must_use]
    pub fn average(&self) -> Duration {
        match u32::try_from(self.frames) {
            Ok(n) if n > 0 => self.total / n,
            _ => Duration::ZERO,
        }
    }
}

/// Windows Graphics Capture backed [`Capture`] implementation.
pub struct WgcCapture {
    source: CaptureSource,
    session: Option<Session>,
    first_system_time: Option<i64>,
    last_system_time: Option<i64>,
    first_instant: Option<Instant>,
    frame_size: Option<(u32, u32)>,
    /// Pixel buffer returned through [`WgcCapture::recycle_buffer`], reused by
    /// the next frame so its allocation (and page faults) are not repeated.
    spare: Option<Vec<u8>>,
    copy_stats: CopyStats,
    /// Duration of the last `copy_to_slot` / `copy_frame` call, for the
    /// pipeline's per-stage timing histogram (no allocation per frame).
    last_copy: Duration,
    /// Minimum spacing between delivered frames (0 = deliver everything).
    min_interval: Duration,
    /// GPU mode: frames stay in VRAM (see [`WgcCapture::gpu_frame`]) and
    /// `CapturedFrame::data` is empty.
    gpu_frames: bool,
    /// Packed LUID of the adapter to create the D3D11 device on (`None` = default).
    adapter_luid: Option<u64>,
    /// Forces the DXGI backend for monitors (tests); see `wants_dxgi`.
    force_dxgi: bool,
}

/// DXGI adapter with the packed LUID (`HighPart << 32 | LowPart`).
fn find_adapter(luid: u64) -> Option<IDXGIAdapter> {
    // SAFETY: plain DXGI factory/adapter queries.
    let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }.ok()?;
    (0..)
        .map_while(|i| unsafe { factory.EnumAdapters1(i) }.ok())
        .find(|a| {
            unsafe { a.GetDesc1() }.is_ok_and(|d| {
                (u64::from(d.AdapterLuid.HighPart as u32) << 32) | u64::from(d.AdapterLuid.LowPart)
                    == luid
            })
        })
        .and_then(|a| a.cast().ok())
}

impl WgcCapture {
    #[must_use]
    pub const fn new(source: CaptureSource) -> Self {
        Self {
            source,
            session: None,
            first_system_time: None,
            last_system_time: None,
            first_instant: None,
            frame_size: None,
            spare: None,
            copy_stats: CopyStats {
                frames: 0,
                total: Duration::ZERO,
            },
            last_copy: Duration::ZERO,
            min_interval: Duration::ZERO,
            gpu_frames: false,
            adapter_luid: None,
            force_dxgi: false,
        }
    }

    /// DXGI duplication (monitors only) when the user forces it or WGC cannot
    /// hide its border (`IsBorderRequired` missing, Windows 10). ADR-031.
    fn wants_dxgi(&self) -> bool {
        if !matches!(self.source, CaptureSource::Monitor { .. }) {
            return false;
        }
        if self.force_dxgi {
            return true;
        }
        match std::env::var("OTOMACHI_CAPTURE_BACKEND").as_deref() {
            Ok("dxgi") => true,
            Ok("wgc") => false,
            _ => !ApiInformation::IsPropertyPresent(
                h!("Windows.Graphics.Capture.GraphicsCaptureSession"),
                h!("IsBorderRequired"),
            )
            .unwrap_or(true),
        }
    }

    /// Switches GPU mode (ADR-026 step 5). On, `next_frame` copies each frame
    /// GPU to GPU into a texture read through [`Self::gpu_frame`] and returns
    /// an empty `data`; off (the default) it returns BGRA pixels in `data`.
    /// May be changed while running.
    pub const fn set_gpu_frames(&mut self, on: bool) {
        self.gpu_frames = on;
    }

    /// Creates the capture device on the adapter with this packed LUID (the
    /// one of the chosen encoder, so frames stay in its VRAM). Applies to the
    /// next `start`; an unknown LUID falls back to the default adapter.
    pub const fn set_adapter_luid(&mut self, luid: Option<u64>) {
        self.adapter_luid = luid;
    }

    /// Whether GPU mode is on.
    #[must_use]
    pub const fn gpu_frames(&self) -> bool {
        self.gpu_frames
    }

    /// The capture's D3D11 device (video support, multithread protected) for a
    /// consumer that reads [`Self::gpu_frame`]. `None` before `start`.
    #[must_use]
    pub fn d3d_device(&self) -> Option<D3d11Device> {
        self.session.as_ref().map(|s| s.d3d_device.clone())
    }

    /// The newest frame delivered in GPU mode. Valid until the next `next_frame`.
    #[must_use]
    pub fn gpu_frame(&self) -> Option<GpuFrame> {
        let slot = self.session.as_ref()?.gpu_slot.as_ref()?;
        Some(GpuFrame {
            texture: slot.texture.clone(),
            width: slot.width,
            height: slot.height,
        })
    }

    /// Reads the newest GPU-mode frame back to CPU as tightly packed BGRA, for
    /// when the consumer cannot use [`Self::gpu_frame`] after all.
    ///
    /// # Errors
    /// When there is no GPU frame or the copy fails.
    pub fn read_gpu_frame(&mut self) -> Result<(Vec<u8>, u32, u32), OtomachiError> {
        let s = self
            .session
            .as_mut()
            .ok_or_else(|| cap_err("read_gpu_frame", "capture not started"))?;
        let texture = s
            .gpu_slot
            .as_ref()
            .map(|g| g.texture.clone())
            .ok_or_else(|| cap_err("read_gpu_frame", "no GPU frame yet"))?;
        let (w, h, data, _) = Self::copy_texture(s, &texture, None)?;
        Ok((data, w, h))
    }

    /// Starts a non-blocking readback of the newest GPU frame: queues a GPU copy
    /// into a staging texture and returns at once. Fetch it later with
    /// [`Self::try_collect_gpu_readback`]. A request made while the previous one
    /// is still uncollected is ignored.
    ///
    /// # Errors
    /// When there is no GPU frame or the staging texture cannot be created.
    pub fn request_gpu_readback(&mut self) -> Result<(), OtomachiError> {
        let s = self
            .session
            .as_mut()
            .ok_or_else(|| cap_err("request_gpu_readback", "capture not started"))?;
        if s.readback_pending {
            return Ok(());
        }
        let texture = s
            .gpu_slot
            .as_ref()
            .map(|g| g.texture.clone())
            .ok_or_else(|| cap_err("request_gpu_readback", "no GPU frame yet"))?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `desc` is a valid out-pointer.
        unsafe { texture.GetDesc(&mut desc) };
        Self::ensure_staging(&s.d3d_device, &mut s.readback, &desc)?;
        if let Some(st) = &s.readback {
            // SAFETY: both textures are valid and share size/format.
            unsafe { s.context.CopyResource(&st.texture, &texture) };
            s.readback_pending = true;
        }
        Ok(())
    }

    /// Collects the readback queued by [`Self::request_gpu_readback`] as tightly
    /// packed BGRA, or `Ok(None)` when none is queued or the GPU has not
    /// finished the copy yet (never waits; try again later).
    ///
    /// # Errors
    /// When mapping fails for a reason other than the GPU still being busy; the
    /// request is dropped.
    pub fn try_collect_gpu_readback(
        &mut self,
    ) -> Result<Option<(Vec<u8>, u32, u32)>, OtomachiError> {
        let Some(s) = self.session.as_mut() else {
            return Ok(None);
        };
        if !s.readback_pending {
            return Ok(None);
        }
        let Some(st) = s.readback.as_ref() else {
            s.readback_pending = false;
            return Ok(None);
        };
        let (w, h) = (st.width, st.height);
        let (row, rows) = (w as usize * 4, h as usize);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: valid staging texture and out-pointer; DO_NOT_WAIT makes Map
        // return DXGI_ERROR_WAS_STILL_DRAWING instead of blocking.
        let mapped_ok = unsafe {
            s.context.Map(
                &st.texture,
                0,
                D3D11_MAP_READ,
                D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                Some(&mut mapped),
            )
        };
        if let Err(e) = mapped_ok {
            if e.code() == DXGI_ERROR_WAS_STILL_DRAWING {
                return Ok(None);
            }
            s.readback_pending = false;
            return Err(cap_err("Map(readback)", e));
        }
        s.readback_pending = false;
        let mut data = vec![0u8; row * rows];
        let pitch = mapped.RowPitch as usize;
        // SAFETY: the mapped memory holds at least RowPitch * Height bytes; it is
        // unmapped right after the copy.
        let copied = unsafe {
            let src = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * rows);
            let r = copy_pitched_rows(src, pitch, row, rows, &mut data);
            s.context.Unmap(&st.texture, 0);
            r
        };
        copied?;
        Ok(Some((data, w, h)))
    }

    /// Asks for about `fps` frames per second: frames that arrive sooner than
    /// half an interval after the previous one are discarded before the
    /// GPU to CPU copy, and Windows is told not to deliver them where it can.
    pub fn set_target_fps(&mut self, fps: u32) {
        self.min_interval = Duration::from_nanos(1_000_000_000 / u64::from(fps.max(1)) / 2);
    }

    /// Dimensions (width, height) of the most recently delivered frame.
    ///
    /// These are the exact dimensions of the returned `CapturedFrame::data`
    /// (`w * h * 4` bytes, BGRA). They may be odd; callers that need even
    /// dimensions (the encoder) must crop.
    #[must_use]
    pub const fn frame_size(&self) -> Option<(u32, u32)> {
        self.frame_size
    }

    /// Counters for the copy path since creation.
    #[must_use]
    pub const fn copy_stats(&self) -> CopyStats {
        self.copy_stats
    }

    /// Duration of the most recent `copy_to_slot` (GPU path) or `copy_frame`
    /// (CPU path). Zero before the first frame.
    #[must_use]
    pub const fn last_copy_duration(&self) -> Duration {
        self.last_copy
    }

    /// Hands back the pixel buffer of a frame that is no longer needed so the
    /// next `next_frame` can reuse its allocation. Optional: without it every
    /// frame allocates a new buffer.
    pub fn recycle_buffer(&mut self, buf: Vec<u8>) {
        self.spare = Some(buf);
    }

    /// Whether Windows Graphics Capture is available on this system.
    #[must_use]
    pub fn is_supported() -> bool {
        GraphicsCaptureSession::IsSupported().unwrap_or(false)
    }

    fn create_item(&self) -> Result<(GraphicsCaptureItem, Option<isize>), OtomachiError> {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| cap_err("capture item factory", e))?;
        match &self.source {
            CaptureSource::Monitor { id, .. } => {
                let handles = monitor_handles();
                let h = handles
                    .get(*id as usize)
                    .ok_or_else(|| OtomachiError::Device(format!("monitor {id} not found")))?;
                // SAFETY: valid HMONITOR obtained from EnumDisplayMonitors.
                unsafe { interop.CreateForMonitor::<GraphicsCaptureItem>(HMONITOR(*h as *mut _)) }
                    .map(|item| (item, None))
                    .map_err(|e| cap_err("CreateForMonitor", e))
            }
            CaptureSource::Window { name } => {
                let w = find_window(name)?;
                // SAFETY: HWND comes from EnumWindows; the call validates it.
                unsafe { interop.CreateForWindow::<GraphicsCaptureItem>(HWND(w.hwnd as *mut _)) }
                    .map(|item| (item, Some(w.hwnd)))
                    .map_err(|e| cap_err("CreateForWindow", e))
            }
            CaptureSource::Application { pid } => {
                let w = main_window_of_pid(*pid)?;
                debug!("application pid {pid}: capturing window {:?}", w.title);
                // SAFETY: the HWND comes from EnumWindows and was visible/non-minimized
                // when selected; CreateForWindow validates it again.
                unsafe { interop.CreateForWindow::<GraphicsCaptureItem>(HWND(w.hwnd as *mut _)) }
                    .map(|item| (item, Some(w.hwnd)))
                    .map_err(|e| cap_err("CreateForWindow (application)", e))
            }
        }
    }

    fn create_session(&self) -> Result<Session, OtomachiError> {
        if !Self::is_supported() {
            return Err(OtomachiError::Unsupported(
                "Windows Graphics Capture is not supported".into(),
            ));
        }
        // SAFETY: initializing WinRT for this thread; mode mismatch is tolerated below.
        if let Err(e) = unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            // RPC_E_CHANGED_MODE (0x80010106): thread already initialized as STA.
            if e.code().0 as u32 != 0x8001_0106 {
                return Err(cap_err("RoInitialize", e));
            }
        }

        let (item, hwnd) = self.create_item()?;

        let adapter = self.adapter_luid.and_then(find_adapter);
        let create = |flags: D3D11_CREATE_DEVICE_FLAG| {
            let mut dev: Option<ID3D11Device> = None;
            let mut ctx: Option<ID3D11DeviceContext> = None;
            // SAFETY: out-pointers reference live locals.
            unsafe {
                D3D11CreateDevice(
                    adapter.as_ref(),
                    if adapter.is_some() {
                        D3D_DRIVER_TYPE_UNKNOWN
                    } else {
                        D3D_DRIVER_TYPE_HARDWARE
                    },
                    HMODULE::default(),
                    flags,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut dev),
                    None,
                    Some(&mut ctx),
                )
            }
            .map(|()| (dev, ctx))
        };
        // Video support lets the encoder run the video processor on this device;
        // old drivers without it still capture.
        let (dev, ctx) =
            create(D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT)
                .or_else(|_| create(D3D11_CREATE_DEVICE_BGRA_SUPPORT))
                .map_err(|e| OtomachiError::Device(format!("D3D11CreateDevice: {e}")))?;
        let d3d_device = dev.ok_or_else(|| OtomachiError::Device("no D3D11 device".into()))?;
        let context = ctx.ok_or_else(|| OtomachiError::Device("no D3D11 context".into()))?;

        // The hardware MFT uses this device from its own threads.
        if let Ok(mt) = d3d_device.cast::<ID3D11Multithread>() {
            // SAFETY: plain flag set on a valid device.
            let _ = unsafe { mt.SetMultithreadProtected(true) };
        }
        let dxgi: IDXGIDevice = d3d_device
            .cast()
            .map_err(|e| cap_err("cast IDXGIDevice", e))?;
        // The capture device is shared with the encoder: ask the driver to run
        // its work at GPU thread priority 7 (OBS does the same). Non-fatal,
        // and disabled with OTOMACHI_GPU_PRIORITY=0 for A/B comparisons.
        if std::env::var("OTOMACHI_GPU_PRIORITY").map_or(true, |v| v != "0") {
            // SAFETY: `dxgi` is a valid IDXGIDevice obtained from the capture device.
            match unsafe { dxgi.SetGPUThreadPriority(7) } {
                Ok(()) => info!("GPU thread priority 7 set on the capture device"),
                Err(e) => {
                    warn!(error = %e, "could not set GPU thread priority 7; continuing")
                }
            }
        } else {
            info!("GPU thread priority not requested (OTOMACHI_GPU_PRIORITY=0)");
        }
        // SAFETY: `dxgi` is a valid IDXGIDevice.
        let device: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
            .and_then(|i| i.cast())
            .map_err(|e| cap_err("CreateDirect3D11DeviceFromDXGIDevice", e))?;

        let dxgi_backend = if self.wants_dxgi() {
            let monitor = match &self.source {
                CaptureSource::Monitor { id, .. } => monitor_handles().get(*id as usize).copied(),
                _ => None,
            };
            // A border is better than no capture: any failure falls back to WGC.
            monitor
                .ok_or_else(|| cap_err("DXGI", "monitor not found"))
                .and_then(|h| setup_dxgi(&d3d_device, HMONITOR(h as *mut _)))
                .inspect_err(|e| warn!("DXGI duplication unavailable, using WGC: {e}"))
                .ok()
        } else {
            None
        };

        let pool_size = item.Size().map_err(|e| cap_err("item size", e))?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            FRAME_POOL_SIZE,
            pool_size,
        )
        .map_err(|e| cap_err("CreateFreeThreaded", e))?;
        let session = pool
            .CreateCaptureSession(&item)
            .map_err(|e| cap_err("CreateCaptureSession", e))?;
        if let Err(e) = session.SetIsCursorCaptureEnabled(true) {
            warn!("could not enable cursor capture: {e}");
        }
        // Win11 / 20348+: remove the yellow capture border. Errors on older Windows are ignored.
        let borderless =
            GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless)
                .and_then(|op| op.get())
                .and_then(|_| session.SetIsBorderRequired(false));
        if let Err(e) = borderless {
            debug!("could not disable capture border: {e}");
        }
        // Win11 22H2+: let the system skip frames above the target rate. Older
        // versions lack the API; capture works without it.
        if !self.min_interval.is_zero() {
            let ticks = (self.min_interval.as_nanos() / 100) as i64;
            if let Err(e) = session.SetMinUpdateInterval(TimeSpan { Duration: ticks }) {
                debug!("could not set the minimum update interval: {e}");
            }
        }
        let closed = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&closed);
        if let Err(e) = item.Closed(
            &TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_, _| {
                flag.store(true, Ordering::SeqCst);
                Ok(())
            }),
        ) {
            warn!("could not watch the capture item for closing: {e}");
        }
        // Never started with DXGI: StartCapture is what draws the border.
        if dxgi_backend.is_none() {
            session
                .StartCapture()
                .map_err(|e| cap_err("StartCapture", e))?;
        }
        info!(
            "{} started: {}x{} source={}",
            if dxgi_backend.is_some() {
                "DXGI"
            } else {
                "WGC"
            },
            pool_size.Width,
            pool_size.Height,
            self.source.label()
        );

        Ok(Session {
            device,
            d3d_device,
            context,
            item,
            pool,
            session,
            pool_size,
            staging: None,
            readback: None,
            readback_pending: false,
            gpu_slot: None,
            closed,
            hwnd,
            last_health: Instant::now(),
            dxgi: dxgi_backend,
        })
    }

    fn frame_texture(frame: &Direct3D11CaptureFrame) -> Result<ID3D11Texture2D, OtomachiError> {
        let surface = frame.Surface().map_err(|e| cap_err("frame surface", e))?;
        let access: IDirect3DDxgiInterfaceAccess = surface
            .cast()
            .map_err(|e| cap_err("cast IDirect3DDxgiInterfaceAccess", e))?;
        // SAFETY: the surface is backed by an ID3D11Texture2D.
        unsafe { access.GetInterface() }.map_err(|e| cap_err("GetInterface<ID3D11Texture2D>", e))
    }

    /// GPU mode: copies the frame texture into the session's shader-readable
    /// slot (no CPU involved, no wait for the GPU).
    fn copy_to_slot(
        s: &mut Session,
        texture: &ID3D11Texture2D,
    ) -> Result<(u32, u32), OtomachiError> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `desc` is a valid out-pointer.
        unsafe { texture.GetDesc(&mut desc) };
        let (w, h) = (desc.Width, desc.Height);
        if w == 0 || h == 0 {
            return Err(cap_err("frame", format!("empty texture {w}x{h}")));
        }
        if s.gpu_slot
            .as_ref()
            .is_none_or(|g| g.width != w || g.height != h)
        {
            let sd = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                ..desc
            };
            let mut tex: Option<ID3D11Texture2D> = None;
            // SAFETY: valid descriptor and out-pointer.
            unsafe { s.d3d_device.CreateTexture2D(&sd, None, Some(&mut tex)) }
                .map_err(|e| cap_err("CreateTexture2D(gpu slot)", e))?;
            let texture = tex.ok_or_else(|| cap_err("CreateTexture2D", "null texture"))?;
            s.gpu_slot = Some(GpuSlot {
                texture,
                width: w,
                height: h,
            });
        }
        if let Some(g) = &s.gpu_slot {
            // SAFETY: both textures are valid and share size/format.
            unsafe { s.context.CopyResource(&g.texture, texture) };
        }
        Ok((w, h))
    }

    /// Makes `slot` a CPU-readable staging texture of `like`'s size and format;
    /// it is only recreated when the size changes.
    fn ensure_staging(
        device: &ID3D11Device,
        slot: &mut Option<Staging>,
        like: &D3D11_TEXTURE2D_DESC,
    ) -> Result<(), OtomachiError> {
        let (w, h) = (like.Width, like.Height);
        if slot
            .as_ref()
            .is_some_and(|st| st.width == w && st.height == h)
        {
            return Ok(());
        }
        let sd = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: like.Format,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        // SAFETY: valid descriptor and out-pointer.
        unsafe { device.CreateTexture2D(&sd, None, Some(&mut tex)) }
            .map_err(|e| cap_err("CreateTexture2D(staging)", e))?;
        let texture = tex.ok_or_else(|| cap_err("CreateTexture2D", "null texture"))?;
        *slot = Some(Staging {
            texture,
            width: w,
            height: h,
        });
        Ok(())
    }

    /// Reads `texture` into a tightly packed BGRA buffer through the staging texture.
    fn copy_texture(
        s: &mut Session,
        texture: &ID3D11Texture2D,
        buf: Option<Vec<u8>>,
    ) -> Result<(u32, u32, Vec<u8>, Duration), OtomachiError> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `desc` is a valid out-pointer.
        unsafe { texture.GetDesc(&mut desc) };
        let (w, h) = (desc.Width, desc.Height);
        if w == 0 || h == 0 {
            return Err(cap_err("frame", format!("empty texture {w}x{h}")));
        }

        Self::ensure_staging(&s.d3d_device, &mut s.staging, &desc)?;
        let staging = s
            .staging
            .as_ref()
            .ok_or_else(|| cap_err("staging", "missing after creation"))?;

        let started = Instant::now();
        let row = w as usize * 4;
        let rows = h as usize;
        let mut data = buf.unwrap_or_default();
        data.clear();
        data.resize(row * rows, 0);
        // SAFETY: both textures are valid and share size/format. The mapped memory
        // holds at least RowPitch * Height bytes, which is all that is read; it is
        // unmapped before returning on every path after a successful Map.
        unsafe {
            s.context.CopyResource(&staging.texture, texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            s.context
                .Map(&staging.texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| cap_err("Map", e))?;
            let pitch = mapped.RowPitch as usize;
            let src = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * rows);
            let copied = copy_pitched_rows(src, pitch, row, rows, &mut data);
            s.context.Unmap(&staging.texture, 0);
            copied?;
        }
        Ok((w, h, data, started.elapsed()))
    }

    /// Attempts to fetch one frame without blocking.
    fn try_grab(&mut self) -> Result<Option<CapturedFrame>, OtomachiError> {
        let Some(s) = self.session.as_mut() else {
            return Ok(None);
        };
        // SAFETY: IsWindow accepts any handle value, stale ones included.
        let gone = s
            .hwnd
            .is_some_and(|h| !unsafe { IsWindow(Some(HWND(h as *mut _))) }.as_bool());
        if gone || s.closed.load(Ordering::SeqCst) {
            return Err(OtomachiError::Device("capture item closed".into()));
        }
        // Silent failures (TDR, game recreating its window) deliver black or
        // stale frames forever; a non-idle Err makes the service recover.
        if s.last_health.elapsed() >= Duration::from_secs(1) {
            s.last_health = Instant::now();
            // SAFETY: plain query on a valid device.
            if let Err(e) = unsafe { s.d3d_device.GetDeviceRemovedReason() } {
                return Err(OtomachiError::Device(format!("D3D11 device removed: {e}")));
            }
            if let (CaptureSource::Application { pid }, Some(bound)) = (&self.source, s.hwnd) {
                let current = main_window_of_pid(*pid).ok().map(|w| w.hwnd);
                if window_replaced(bound, current) {
                    return Err(OtomachiError::Device(
                        "captured window replaced by another window of the process".into(),
                    ));
                }
            }
        }
        if s.dxgi.is_some() {
            return self.try_grab_dxgi();
        }
        // An error / null frame simply means no frame is available yet.
        let Ok(frame) = s.pool.TryGetNextFrame() else {
            return Ok(None);
        };

        // Handle content resizes by recreating the pool.
        if let Ok(cs) = frame.ContentSize() {
            if (cs.Width != s.pool_size.Width || cs.Height != s.pool_size.Height)
                && cs.Width > 0
                && cs.Height > 0
            {
                debug!("capture size changed to {}x{}", cs.Width, cs.Height);
                s.pool_size = cs;
                if let Err(e) = s.pool.Recreate(
                    &s.device,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    FRAME_POOL_SIZE,
                    cs,
                ) {
                    warn!("pool Recreate failed: {e}");
                }
            }
        }

        let sys_time = frame.SystemRelativeTime().ok().map(|t| t.Duration);
        if self.too_soon(sys_time) {
            let _ = frame.Close();
            return Ok(None);
        }
        let copied = Self::frame_texture(&frame).and_then(|t| self.grab_copy(&t));
        // Return the frame to the pool even when the copy failed.
        let _ = frame.Close();
        let (w, h, data) = copied?;
        Ok(Some(self.stamp(sys_time, w, h, data)))
    }

    /// DXGI Desktop Duplication twin of the WGC branch of `try_grab`.
    fn try_grab_dxgi(&mut self) -> Result<Option<CapturedFrame>, OtomachiError> {
        let Some(s) = self.session.as_mut() else {
            return Ok(None);
        };
        let Some(d) = s.dxgi.as_mut() else {
            return Ok(None);
        };
        if d.dup.is_none() {
            // After ACCESS_LOST (UAC, mode change) this fails until the desktop is back.
            d.dup = open_duplication(&d.output, &s.d3d_device).ok();
        }
        let Some(dup) = d.dup.clone() else {
            return Ok(None);
        };
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        // SAFETY: out-pointers reference live locals.
        match unsafe { dup.AcquireNextFrame(0, &mut info, &mut resource) } {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                debug!("desktop duplication lost; recreating");
                d.dup = open_duplication(&d.output, &s.d3d_device).ok();
                return Ok(None);
            }
            Err(e) => return Err(cap_err("AcquireNextFrame", e)),
        }
        let sys_time = Some(if info.LastPresentTime != 0 {
            qpc_to_100ns(info.LastPresentTime)
        } else {
            let mut now = 0i64;
            // SAFETY: valid out-pointer.
            let _ = unsafe { QueryPerformanceCounter(&mut now) };
            qpc_to_100ns(now)
        });
        // AccumulatedFrames == 0 (pointer-only update) is delivered on purpose:
        // the cursor moved even though the desktop texture did not change.
        let copied = if self.too_soon(sys_time) {
            Ok(None)
        } else {
            resource
                .ok_or_else(|| cap_err("AcquireNextFrame", "null resource"))
                .and_then(|r| {
                    r.cast::<ID3D11Texture2D>()
                        .map_err(|e| cap_err("cast texture", e))
                })
                .and_then(|t| {
                    let t = self
                        .session
                        .as_mut()
                        .map_or_else(|| t.clone(), |s| draw_cursor_on_copy(s, &t));
                    self.grab_copy(&t).map(Some)
                })
        };
        // SAFETY: a frame was acquired above and is released exactly once.
        let _ = unsafe { dup.ReleaseFrame() };
        Ok(copied?.map(|(w, h, data)| self.stamp(sys_time, w, h, data)))
    }

    /// Whether a frame at `sys_time` is too close to the last delivered one:
    /// it is dropped before the expensive GPU to CPU copy.
    fn too_soon(&self, sys_time: Option<i64>) -> bool {
        match (sys_time, self.last_system_time) {
            (Some(t), Some(last)) => {
                Duration::from_nanos(u64::try_from(t - last).unwrap_or(0) * 100) < self.min_interval
            }
            _ => false,
        }
    }

    /// Copies `texture` out (GPU slot or CPU buffer) and updates the copy timing.
    fn grab_copy(
        &mut self,
        texture: &ID3D11Texture2D,
    ) -> Result<(u32, u32, Vec<u8>), OtomachiError> {
        let Some(s) = self.session.as_mut() else {
            return Err(cap_err("copy", "capture not started"));
        };
        let (copied, copy_time) = if self.gpu_frames {
            let started = Instant::now();
            let copied = Self::copy_to_slot(s, texture);
            (
                copied.map(|(w, h)| (w, h, Vec::new(), Duration::ZERO)),
                started.elapsed(),
            )
        } else {
            let copied = Self::copy_texture(s, texture, self.spare.take());
            let elapsed = copied
                .as_ref()
                .map_or(Duration::ZERO, |&(_, _, _, elapsed)| elapsed);
            (copied, elapsed)
        };
        self.last_copy = copy_time;
        let (w, h, data, copy_time) = copied?;
        self.copy_stats.frames += 1;
        self.copy_stats.total += copy_time;
        Ok((w, h, data))
    }

    /// Builds the delivered frame from the capture time (100 ns units).
    fn stamp(&mut self, sys_time: Option<i64>, w: u32, h: u32, data: Vec<u8>) -> CapturedFrame {
        let now = Instant::now();
        let first_instant = *self.first_instant.get_or_insert(now);
        // The timestamp is the frame's own capture time (SystemRelativeTime),
        // anchored to the first frame's arrival, not the arrival of this one.
        let (timestamp, pts, duration) = if let Some(t) = sys_time {
            let first = *self.first_system_time.get_or_insert(t);
            let since_first = Duration::from_nanos(u64::try_from(t - first).unwrap_or(0) * 100);
            let pts = (t - first).max(0) * 100;
            let dur = self.last_system_time.map_or(0, |l| (t - l).max(0) * 100);
            self.last_system_time = Some(t);
            (
                first_instant + since_first,
                pts,
                Duration::from_nanos(dur as u64),
            )
        } else {
            (
                now,
                i64::try_from(now.duration_since(first_instant).as_nanos()).unwrap_or(i64::MAX),
                Duration::ZERO,
            )
        };

        self.frame_size = Some((w, h));
        CapturedFrame {
            meta: FrameMeta::new(timestamp, pts, duration, false),
            data,
        }
    }
}

/// Copies `h` rows of `row` bytes from a mapped staging buffer, where consecutive
/// rows are `pitch` bytes apart (`D3D11_MAPPED_SUBRESOURCE::RowPitch`), into the
/// tightly packed `dst` (`dst.len() == row * h`).
///
/// `pitch` is usually larger than `row`, and `row` is `width * 4`, which need not
/// be aligned for odd widths. Only the bytes of each row are copied; the padding
/// is skipped.
fn copy_pitched_rows(
    src: &[u8],
    pitch: usize,
    row: usize,
    h: usize,
    dst: &mut [u8],
) -> Result<(), OtomachiError> {
    if dst.len() != row * h || pitch < row {
        return Err(cap_err(
            "copy rows",
            format!(
                "bad layout: row {row}, pitch {pitch}, h {h}, dst {} bytes",
                dst.len()
            ),
        ));
    }
    if dst.is_empty() {
        return Ok(());
    }
    // The last row only needs `row` bytes, not a full pitch.
    let needed = pitch * (h - 1) + row;
    if src.len() < needed {
        return Err(cap_err(
            "copy rows",
            format!("source too short: {} < {needed} bytes", src.len()),
        ));
    }
    if pitch == row {
        dst.copy_from_slice(&src[..row * h]);
    } else {
        for (d, s) in dst.chunks_exact_mut(row).zip(src.chunks(pitch)) {
            d.copy_from_slice(&s[..row]);
        }
    }
    Ok(())
}

#[async_trait]
impl Capture for WgcCapture {
    async fn start(&mut self) -> Result<(), OtomachiError> {
        if self.session.is_some() {
            return Ok(());
        }
        self.first_system_time = None;
        self.last_system_time = None;
        self.first_instant = None;
        self.session = Some(self.create_session()?);
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), OtomachiError> {
        if let Some(s) = self.session.take() {
            // `Close()` is synchronous and, after a hardware encoder has just
            // released the shared D3D11 device, can block indefinitely (seen
            // with the NVENC SDK path). Bound the wait: the pipeline thread must
            // always be able to stop, even if WinRT keeps closing in background.
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let pending = PENDING_CLOSES.fetch_add(1, Ordering::SeqCst) + 1;
            if pending > 1 {
                warn!(pending, "WGC closer is still busy; sessions are piling up");
            }
            if closer().send((s, done_tx)).is_err() {
                PENDING_CLOSES.fetch_sub(1, Ordering::SeqCst);
            }
            if done_rx.recv_timeout(WGC_CLOSE_TIMEOUT).is_err() {
                warn!(
                    timeout_ms = WGC_CLOSE_TIMEOUT.as_millis(),
                    "WGC stop timed out; the session is closing in the background"
                );
            } else {
                info!("WGC stopped");
            }
        }
        Ok(())
    }

    async fn next_frame(&mut self) -> Result<Option<CapturedFrame>, OtomachiError> {
        if self.session.is_none() {
            return Ok(None);
        }
        let deadline = Instant::now() + FRAME_TIMEOUT;
        loop {
            if let Some(f) = self.try_grab()? {
                return Ok(Some(f));
            }
            if Instant::now() >= deadline {
                return Err(OtomachiError::Capture(
                    "timed out waiting for a frame".into(),
                ));
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    fn get_source(&self) -> CaptureSource {
        self.source.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_replaced_only_for_a_different_window() {
        assert!(!window_replaced(5, Some(5)));
        assert!(!window_replaced(5, None));
        assert!(window_replaced(5, Some(6)));
    }

    fn display(id: u32, friendly: Option<&str>, primary: bool, hz: Option<u32>) -> DisplayInfo {
        DisplayInfo {
            id,
            name: format!(r"\\.\DISPLAY{}", id + 1),
            width: 1920,
            height: 1080,
            primary,
            friendly_name: friendly.map(String::from),
            refresh_hz: hz,
        }
    }

    #[test]
    fn display_label_formats_friendly_name_primary_and_refresh() {
        assert_eq!(
            display(0, Some("LG ULTRAGEAR"), true, Some(144)).label(),
            "Pantalla 1 — LG ULTRAGEAR · Principal · 1920×1080 @ 144 Hz"
        );
        assert_eq!(
            display(1, None, false, None).label(),
            "Pantalla 2 · 1920×1080"
        );
        assert_eq!(
            display(1, Some(""), false, Some(60)).label(),
            "Pantalla 2 · 1920×1080 @ 60 Hz"
        );
    }

    #[test]
    fn monitors_enumerate() {
        let m = enumerate_monitors().expect("enumerate");
        if m.is_empty() {
            eprintln!("SKIP: no monitor (headless session)");
            return;
        }
        for d in &m {
            assert!(d.width > 0 && d.height > 0, "bad size: {d:?}");
        }
    }

    #[test]
    fn windows_enumerate_does_not_fail() {
        let w = enumerate_windows().expect("enumerate windows");
        assert!(w.iter().all(|x| !x.title.trim().is_empty()));
    }

    fn win(hwnd: isize, pid: u32) -> WindowInfo {
        WindowInfo {
            hwnd,
            title: format!("w{hwnd}"),
            pid,
        }
    }

    #[test]
    fn main_window_is_largest_visible_of_pid() {
        let windows = [win(1, 7), win(2, 7), win(3, 7), win(4, 8), win(5, 7)];
        // hwnd 3 is minimized/hidden (None), hwnd 4 belongs to another pid.
        let area = |h: isize| match h {
            1 => Some(100),
            2 => Some(500),
            3 => None,
            4 => Some(9_999),
            _ => Some(250),
        };
        let picked = select_main_window(7, &windows, area).expect("main window");
        assert_eq!(picked.hwnd, 2);
        assert_eq!(picked.pid, 7);
    }

    #[test]
    fn main_window_none_when_pid_has_no_capturable_window() {
        let windows = [win(1, 7), win(2, 9)];
        assert!(select_main_window(7, &windows, |_| None).is_none());
        assert!(select_main_window(42, &windows, |_| Some(1)).is_none());
    }

    #[tokio::test]
    async fn application_capture_of_existing_window() {
        if !WgcCapture::is_supported() {
            eprintln!("SKIP: Windows Graphics Capture not supported");
            return;
        }
        let Some(w) = enumerate_windows()
            .expect("windows")
            .into_iter()
            .find(|w| window_area(w.hwnd).is_some())
        else {
            eprintln!("SKIP: no visible window to capture");
            return;
        };
        let source = CaptureSource::Application { pid: w.pid };
        let mut cap = WgcCapture::new(source.clone());
        if let Err(e) = cap.start().await {
            eprintln!("SKIP: application capture could not start: {e}");
            return;
        }
        assert_eq!(cap.get_source(), source);
        cap.stop().await.expect("stop");
    }

    #[tokio::test]
    async fn application_capture_without_window_fails() {
        if !WgcCapture::is_supported() {
            return;
        }
        // PID 0xFFFF_FFFF is never a live process on Windows.
        let mut cap = WgcCapture::new(CaptureSource::Application { pid: u32::MAX });
        assert!(matches!(cap.start().await, Err(OtomachiError::Device(_))));
    }

    #[test]
    fn exe_matching_ignores_case_and_extension() {
        assert!(exe_matches("Game.EXE", "game"));
        assert!(exe_matches("game.exe", " GAME.exe "));
        assert!(!exe_matches("game2.exe", "game"));
    }

    #[test]
    fn covers_requires_the_whole_monitor() {
        let r = |l, t, rr, b| RECT {
            left: l,
            top: t,
            right: rr,
            bottom: b,
        };
        let mon = r(0, 0, 1920, 1080);
        assert!(covers(r(0, 0, 1920, 1080), mon));
        assert!(covers(r(-8, -8, 1928, 1088), mon));
        assert!(!covers(r(0, 0, 1920, 1040), mon));
    }

    #[test]
    fn copy_rows_without_padding() {
        let src: Vec<u8> = (0..24).collect(); // 3 rows of 8 bytes, pitch 8
        let mut dst = vec![0u8; 24];
        copy_pitched_rows(&src, 8, 8, 3, &mut dst).unwrap();
        assert_eq!(dst, src);
    }

    #[test]
    fn copy_rows_skips_row_pitch_padding() {
        // Odd width 641 -> row = 2564 bytes, GPU pitch 2816 (padding 252 bytes).
        let (row, pitch, h) = (641 * 4, 2816, 3);
        let mut src = vec![0xEE; pitch * h]; // padding filled with garbage
        for y in 0..h {
            for x in 0..row {
                src[y * pitch + x] = (y * 31 + x) as u8;
            }
        }
        let mut dst = vec![0u8; row * h];
        copy_pitched_rows(&src, pitch, row, h, &mut dst).unwrap();
        for y in 0..h {
            for x in 0..row {
                assert_eq!(dst[y * row + x], (y * 31 + x) as u8, "row {y} byte {x}");
            }
        }
    }

    #[test]
    fn copy_rows_accepts_short_last_row_source() {
        // Only RowPitch*(h-1) + row bytes are guaranteed to be readable.
        let (row, pitch, h) = (10, 16, 4);
        let src = vec![7u8; pitch * (h - 1) + row];
        let mut dst = vec![0u8; row * h];
        copy_pitched_rows(&src, pitch, row, h, &mut dst).unwrap();
        assert!(dst.iter().all(|&b| b == 7));
    }

    #[test]
    fn copy_rows_rejects_bad_layout() {
        let src = vec![0u8; 64];
        let mut dst = vec![0u8; 16];
        // pitch smaller than a row
        assert!(copy_pitched_rows(&src, 4, 8, 2, &mut dst).is_err());
        // destination size does not match row * h
        assert!(copy_pitched_rows(&src, 8, 8, 3, &mut dst).is_err());
        // source too short for the last row
        let mut dst = vec![0u8; 16];
        assert!(copy_pitched_rows(&src[..10], 8, 8, 2, &mut dst).is_err());
    }

    #[test]
    fn copy_rows_empty_is_ok() {
        let mut dst: Vec<u8> = Vec::new();
        copy_pitched_rows(&[], 0, 0, 0, &mut dst).unwrap();
    }

    #[test]
    fn copy_stats_average() {
        let zero = CopyStats {
            frames: 0,
            total: Duration::ZERO,
        };
        assert_eq!(zero.average(), Duration::ZERO);
        let s = CopyStats {
            frames: 4,
            total: Duration::from_millis(10),
        };
        assert_eq!(s.average(), Duration::from_micros(2_500));
    }

    /// Frame throughput and copy cost on the primary monitor over 3 s.
    /// Run: `cargo test --release -p otomachi-capture-win -- --ignored --nocapture`.
    /// Windows only delivers frames when the screen changes: animate something.
    #[tokio::test]
    #[ignore = "benchmark: needs an interactive desktop; run in --release"]
    async fn bench_next_frame_monitor() {
        if !WgcCapture::is_supported() {
            eprintln!("SKIP: Windows Graphics Capture not supported");
            return;
        }
        let monitors = enumerate_monitors().expect("monitors");
        let m = monitors.iter().find(|m| m.primary).unwrap_or(&monitors[0]);
        let mut cap = WgcCapture::new(CaptureSource::Monitor {
            id: m.id,
            name: m.name.clone(),
        });
        cap.start().await.expect("start");

        // Phase 1 allocates a fresh buffer per frame; phase 2 hands each buffer
        // back with `recycle_buffer` (what the pipeline should do).
        for (label, recycle) in [("fresh buffers", false), ("recycled buffers", true)] {
            let before = cap.copy_stats();
            let started = Instant::now();
            let mut frames = 0u64;
            let mut unique = 0u64;
            let mut timeouts = 0u64;
            let mut prev: Option<Vec<u8>> = None;
            while started.elapsed() < Duration::from_secs(3) {
                match cap.next_frame().await {
                    Ok(Some(f)) => {
                        frames += 1;
                        if prev.as_deref() != Some(f.data.as_slice()) {
                            unique += 1;
                        }
                        if let Some(old) = prev.replace(f.data) {
                            if recycle {
                                cap.recycle_buffer(old);
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(_) => timeouts += 1,
                }
            }
            let secs = started.elapsed().as_secs_f64();
            let after = cap.copy_stats();
            let copied = after.frames - before.frames;
            let copy_total = after.total - before.total;
            let copy_avg_ms = if copied > 0 {
                copy_total.as_secs_f64() * 1000.0 / copied as f64
            } else {
                0.0
            };
            let size = cap.frame_size().unwrap_or((0, 0));
            eprintln!(
                "[{label}] monitor {}x{} ({}): {frames} frames in {secs:.2}s = {:.1} fps; \
                 unique content {unique} ({:.1}/s); timeouts {timeouts}; \
                 copy avg {copy_avg_ms:.3} ms over {copied} frames",
                size.0,
                size.1,
                m.name,
                frames as f64 / secs,
                unique as f64 / secs,
            );
        }
        cap.stop().await.expect("stop");
    }

    #[tokio::test]
    async fn gpu_readback_is_collected_without_blocking() {
        if !WgcCapture::is_supported() {
            eprintln!("SKIP: Windows Graphics Capture not supported");
            return;
        }
        let monitors = enumerate_monitors().unwrap_or_default();
        let Some(m) = monitors.first() else {
            eprintln!("SKIP: no monitor (headless session)");
            return;
        };
        let mut cap = WgcCapture::new(CaptureSource::Monitor {
            id: m.id,
            name: m.name.clone(),
        });
        cap.set_gpu_frames(true);
        if let Err(e) = cap.start().await {
            eprintln!("SKIP: capture could not start: {e}");
            return;
        }
        if !matches!(cap.next_frame().await, Ok(Some(_))) {
            eprintln!("SKIP: no frame delivered");
            return;
        }
        assert!(cap.try_collect_gpu_readback().expect("idle").is_none());
        cap.request_gpu_readback().expect("request");
        let deadline = Instant::now() + Duration::from_secs(2);
        let (data, w, h) = loop {
            if let Some(r) = cap.try_collect_gpu_readback().expect("collect") {
                break r;
            }
            assert!(Instant::now() < deadline, "readback never completed");
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(data.len(), w as usize * h as usize * 4);
        assert!(cap.try_collect_gpu_readback().expect("drained").is_none());
        cap.stop().await.expect("stop");
    }

    #[tokio::test]
    async fn captures_real_monitor_frame_with_dxgi() {
        let monitors = enumerate_monitors().unwrap_or_default();
        let Some(m) = monitors.first() else {
            eprintln!("SKIP: no monitor (headless session)");
            return;
        };
        let mut cap = WgcCapture::new(CaptureSource::Monitor {
            id: m.id,
            name: m.name.clone(),
        });
        cap.force_dxgi = true;
        if let Err(e) = cap.start().await {
            eprintln!("SKIP: capture could not start: {e}");
            return;
        }
        let used_dxgi = cap.session.as_ref().is_some_and(|s| s.dxgi.is_some());
        eprintln!("DXGI backend active: {used_dxgi}");
        match cap.next_frame().await {
            Ok(Some(frame)) => {
                let (w, h) = cap.frame_size().expect("frame size");
                eprintln!("captured {w}x{h} frame ({} bytes)", frame.data.len());
                assert!(w > 0 && h > 0);
                assert_eq!(frame.data.len(), w as usize * h as usize * 4);
            }
            Ok(None) => panic!("capture ended unexpectedly"),
            Err(e) => eprintln!("SKIP: no frame delivered: {e}"),
        }
        cap.stop().await.expect("stop");
    }

    #[tokio::test]
    async fn captures_real_monitor_frame() {
        if !WgcCapture::is_supported() {
            eprintln!("SKIP: Windows Graphics Capture not supported");
            return;
        }
        let monitors = enumerate_monitors().unwrap_or_default();
        let Some(m) = monitors.first() else {
            eprintln!("SKIP: no monitor (headless session)");
            return;
        };
        let mut cap = WgcCapture::new(CaptureSource::Monitor {
            id: m.id,
            name: m.name.clone(),
        });
        if let Err(e) = cap.start().await {
            eprintln!("SKIP: capture could not start: {e}");
            return;
        }
        assert_eq!(
            cap.get_source(),
            CaptureSource::Monitor {
                id: m.id,
                name: m.name.clone()
            }
        );
        match cap.next_frame().await {
            Ok(Some(frame)) => {
                let (w, h) = cap.frame_size().expect("frame size");
                eprintln!("captured {w}x{h} frame ({} bytes)", frame.data.len());
                assert!(w > 0 && h > 0);
                assert_eq!(frame.data.len(), w as usize * h as usize * 4);
                assert!(!frame.meta.is_keyframe);
            }
            Ok(None) => panic!("capture ended unexpectedly"),
            Err(e) => {
                // A static desktop may legitimately produce no frame within the timeout.
                eprintln!("SKIP: no frame delivered: {e}");
            }
        }
        cap.stop().await.expect("stop");
        assert!(cap.next_frame().await.expect("after stop").is_none());
    }
}
