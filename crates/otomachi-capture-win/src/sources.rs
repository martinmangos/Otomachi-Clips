//! What can be captured: monitors, windows and processes.

use super::*;
use windows::Win32::UI::WindowsAndMessaging::GetShellWindow;

/// Information about a connected display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayInfo {
    /// Index in the list returned by [`enumerate_monitors`].
    pub id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

/// Information about a visible top-level window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub pid: u32,
}

pub(super) fn monitor_handles() -> Vec<isize> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the pointer to the Vec passed below, alive during the call.
        let v = unsafe { &mut *(data.0 as *mut Vec<isize>) };
        v.push(m.0 as isize);
        BOOL(1)
    }
    let mut handles: Vec<isize> = Vec::new();
    // SAFETY: the callback only dereferences the Vec pointer, valid for the whole call.
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(cb),
            LPARAM(&mut handles as *mut Vec<isize> as isize),
        )
    };
    handles
}

pub(super) fn monitor_info(handle: isize, id: u32) -> Result<DisplayInfo, OtomachiError> {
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
    // The rectangle is scaled for processes that are not DPI aware; the display
    // mode is in the pixels that get captured.
    let (width, height) = mode_size(&info.szDevice).unwrap_or((
        (r.right - r.left).max(0) as u32,
        (r.bottom - r.top).max(0) as u32,
    ));
    Ok(DisplayInfo {
        id,
        name: String::from_utf16_lossy(&info.szDevice[..len]),
        width,
        height,
        // MONITORINFOF_PRIMARY == 1
        primary: info.monitorInfo.dwFlags & 1 != 0,
    })
}

/// Pixels of the current mode of the display `device` (NUL-terminated).
fn mode_size(device: &[u16]) -> Option<(u32, u32)> {
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: the device name is NUL-terminated and `mode` has `dmSize` set.
    let found =
        unsafe { EnumDisplaySettingsW(PCWSTR(device.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode) };
    let size = (mode.dmPelsWidth, mode.dmPelsHeight);
    (found.as_bool() && size.0 > 0 && size.1 > 0).then_some(size)
}

/// Lists connected monitors. `DisplayInfo::id` is the index in this list.
pub fn enumerate_monitors() -> Result<Vec<DisplayInfo>, OtomachiError> {
    monitor_handles()
        .into_iter()
        .enumerate()
        .map(|(i, h)| monitor_info(h, i as u32))
        .collect()
}

pub(super) fn is_visible(hwnd: HWND) -> bool {
    // SAFETY: plain query; a stale handle only makes it return false.
    unsafe { IsWindowVisible(hwnd) }.as_bool()
}

pub(super) fn is_minimized(hwnd: HWND) -> bool {
    // SAFETY: plain query; a stale handle only makes it return false.
    unsafe { IsIconic(hwnd) }.as_bool()
}

pub(super) fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: the out-pointer is a valid local; a stale handle only fails.
    unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
    Some(rect)
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: the out-pointer is a valid local.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

/// A visible window with a title, as [`enumerate_windows`] lists it.
fn capturable(hwnd: HWND) -> Option<WindowInfo> {
    if !is_visible(hwnd) {
        return None;
    }
    let mut buf = [0u16; 512];
    // SAFETY: the buffer is valid for its whole length.
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    let title = String::from_utf16_lossy(&buf[..usize::try_from(n).unwrap_or(0)]);
    if title.trim().is_empty() {
        return None;
    }
    Some(WindowInfo {
        hwnd: hwnd.0 as isize,
        title,
        pid: window_pid(hwnd),
    })
}

/// Lists visible top-level windows that have a non-empty title.
pub fn enumerate_windows() -> Result<Vec<WindowInfo>, OtomachiError> {
    unsafe extern "system" fn cb(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` points to the Vec passed below, alive during the call.
        let v = unsafe { &mut *(data.0 as *mut Vec<WindowInfo>) };
        if let Some(window) = capturable(hwnd) {
            v.push(window);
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
        // SAFETY: only sets this thread's last-error value.
        unsafe { SetLastError(WIN32_ERROR(0)) };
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
pub(super) fn window_area(hwnd: isize) -> Option<u64> {
    let hwnd = HWND(hwnd as *mut _);
    if !is_visible(hwnd) || is_minimized(hwnd) {
        return None;
    }
    let r = window_rect(hwnd)?;
    let w = (r.right - r.left).max(0) as u64;
    let h = (r.bottom - r.top).max(0) as u64;
    (w * h > 0).then_some(w * h)
}

/// How much a window is the one meant by its program; `None` when it cannot be
/// that. One the picker offers beats any other, however large, and then the
/// larger wins. The desktop is never it: it belongs to `explorer.exe` and spans
/// every screen, and was recorded instead of the folder that had been chosen.
pub(super) fn window_rank(hwnd: isize) -> Option<(bool, u64)> {
    // SAFETY: plain query with no arguments.
    let desktop = unsafe { GetShellWindow() };
    if hwnd == desktop.0 as isize {
        return None;
    }
    window_area(hwnd).map(|area| (listing::offered(HWND(hwnd as *mut _)), area))
}

/// Picks the main window of `pid`: the candidate with the highest `rank` among
/// those that have one. Ties keep the one enumerated last.
pub(super) fn select_main_window<K: Ord>(
    pid: u32,
    windows: &[WindowInfo],
    rank: impl Fn(isize) -> Option<K>,
) -> Option<WindowInfo> {
    windows
        .iter()
        .filter(|w| w.pid == pid)
        .filter_map(|w| rank(w.hwnd).map(|r| (r, w)))
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, w)| w.clone())
}

/// Main visible window of a process, used for `CaptureSource::Application`.
pub(super) fn main_window_of_pid(pid: u32) -> Result<WindowInfo, OtomachiError> {
    let windows = enumerate_windows()?;
    select_main_window(pid, &windows, window_rank)
        .ok_or_else(|| OtomachiError::Device(format!("no visible window for pid {pid}")))
}

pub(super) fn find_window(name: &str) -> Result<WindowInfo, OtomachiError> {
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
    let path = exe_path_of_pid(pid)?;
    path.rsplit(['\\', '/']).next().map(str::to_string)
}

/// Full path of the executable of a process, if it can be queried.
pub fn exe_path_of_pid(pid: u32) -> Option<String> {
    // SAFETY: opening a process for a limited query has no preconditions.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: the buffer outlives the call and `len` holds its capacity.
    let queried = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    };
    // SAFETY: the handle was opened above and is not used afterwards.
    let _ = unsafe { CloseHandle(process) };
    queried.ok()?;
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

/// Whether `exe` (a file name, with or without `.exe`, any case) names `candidate`.
pub(super) fn exe_matches(candidate: &str, exe: &str) -> bool {
    let norm = |s: &str| s.trim().to_lowercase().trim_end_matches(".exe").to_string();
    norm(candidate) == norm(exe)
}

/// PID of the process named `exe` that owns the window ranked highest
/// ([`window_rank`]).
///
/// # Errors
/// `Device` when no running process with that name has a capturable window.
pub fn pid_of_exe(exe: &str) -> Result<u32, OtomachiError> {
    let windows = enumerate_windows()?;
    let mut best: Option<((bool, u64), u32)> = None;
    for w in &windows {
        if !exe_name_of_pid(w.pid).is_some_and(|n| exe_matches(&n, exe)) {
            continue;
        }
        if let Some(a) = window_rank(w.hwnd) {
            if best.is_none_or(|(b, _)| a >= b) {
                best = Some((a, w.pid));
            }
        }
    }
    best.map(|(_, pid)| pid)
        .ok_or_else(|| OtomachiError::Device(format!("no visible window for process {exe}")))
}

/// True when `win` covers the whole of `mon`.
pub(super) fn covers(win: RECT, mon: RECT) -> bool {
    win.left <= mon.left && win.top <= mon.top && win.right >= mon.right && win.bottom >= mon.bottom
}

/// PID of the foreground window when it covers its whole monitor (a game in
/// fullscreen or borderless), ignoring the desktop shell. `None` otherwise.
#[must_use]
pub fn foreground_fullscreen_pid() -> Option<u32> {
    // SAFETY: plain query with no arguments.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() || !is_visible(hwnd) || is_minimized(hwnd) {
        return None;
    }
    if !covers(window_rect(hwnd)?, monitor_rect(hwnd)?) {
        return None;
    }
    let pid = window_pid(hwnd);
    let shell = exe_name_of_pid(pid).is_some_and(|n| exe_matches(&n, "explorer"));
    (pid != 0 && !shell).then_some(pid)
}

/// The whole area of the monitor showing `hwnd`.
fn monitor_rect(hwnd: HWND) -> Option<RECT> {
    // SAFETY: plain query; a stale handle yields a null monitor.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) };
    if monitor.0.is_null() {
        return None;
    }
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `info` is a properly sized MONITORINFOEXW with cbSize set.
    let ok = unsafe { GetMonitorInfoW(monitor, &mut info as *mut MONITORINFOEXW as *mut _) };
    ok.as_bool().then_some(info.monitorInfo.rcMonitor)
}
