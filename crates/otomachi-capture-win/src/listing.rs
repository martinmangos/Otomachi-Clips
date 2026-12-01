//! What a person would pick from: the windows Alt+Tab shows, with their
//! executable, and the monitors with the name of their model.

use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL,
    DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME,
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
    QueryDisplayConfig,
};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOTOWNER, GWL_EXSTYLE, GetAncestor, GetLastActivePopup, GetWindowLongPtrW, WS_EX_APPWINDOW,
    WS_EX_TOOLWINDOW,
};

use super::*;

/// Smaller windows are helpers nobody means to record.
const MIN_WIDTH: i32 = 160;
const MIN_HEIGHT: i32 = 100;

/// A window offered for recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedWindow {
    pub title: String,
    pub pid: u32,
    /// Full path of the process' executable.
    pub exe_path: String,
    pub minimized: bool,
    /// On-screen area in pixels; 0 while minimized.
    pub area: u64,
}

/// What Windows knows about the screen behind a monitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorModel {
    /// GDI device name, as [`DisplayInfo::name`] reports it.
    pub device: String,
    /// Model name from the screen's EDID; empty when it gives none.
    pub model: String,
    /// A built-in panel (a laptop's own screen).
    pub internal: bool,
}

/// Whether Alt+Tab would show this window (Raymond Chen, "Which windows appear
/// in the Alt+Tab list?"): not a tool window, and the visible representative of
/// its owner chain unless it asks for its own taskbar entry.
fn in_alt_tab(hwnd: HWND) -> bool {
    // SAFETY: style query; a stale handle yields 0.
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    if style & WS_EX_APPWINDOW.0 != 0 {
        return true;
    }
    if style & WS_EX_TOOLWINDOW.0 != 0 {
        return false;
    }
    // SAFETY: owner chain query; a stale handle yields a null window.
    let mut walk = unsafe { GetAncestor(hwnd, GA_ROOTOWNER) };
    loop {
        // SAFETY: as above.
        let popup = unsafe { GetLastActivePopup(walk) };
        if popup == walk || sources::is_visible(popup) {
            return popup == hwnd;
        }
        walk = popup;
    }
}

/// Windows hides some windows without making them invisible (suspended apps,
/// other virtual desktops).
fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: the out-pointer is a u32, the size this attribute writes.
    let queried = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
    };
    queried.is_ok() && cloaked != 0
}

/// Whether a person is offered this window: on screen as far as they can tell.
pub(super) fn offered(hwnd: HWND) -> bool {
    !is_cloaked(hwnd) && in_alt_tab(hwnd)
}

fn listed(window: &WindowInfo) -> Option<ListedWindow> {
    let hwnd = HWND(window.hwnd as *mut _);
    if !offered(hwnd) {
        return None;
    }
    let minimized = sources::is_minimized(hwnd);
    let mut area = 0;
    if !minimized {
        let rect = sources::window_rect(hwnd)?;
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        if width < MIN_WIDTH || height < MIN_HEIGHT {
            return None;
        }
        area = u64::try_from(width).ok()? * u64::try_from(height).ok()?;
    }
    Some(ListedWindow {
        title: window.title.clone(),
        pid: window.pid,
        exe_path: exe_path_of_pid(window.pid)?,
        minimized,
        area,
    })
}

/// The windows Alt+Tab would show, most recently used first.
///
/// # Errors
/// Propagates window enumeration failures.
pub fn listable_windows() -> Result<Vec<ListedWindow>, OtomachiError> {
    Ok(enumerate_windows()?.iter().filter_map(listed).collect())
}

fn wide_text(raw: &[u16]) -> String {
    let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
    String::from_utf16_lossy(&raw[..end])
}

/// A request header of `T` for one source or target of an adapter.
fn header<T>(
    kind: windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_TYPE,
    adapter: windows::Win32::Foundation::LUID,
    id: u32,
) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: kind,
        size: size_of::<T>() as u32,
        adapterId: adapter,
        id,
    }
}

fn model_of(path: &DISPLAYCONFIG_PATH_INFO) -> Option<MonitorModel> {
    let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
        header: header::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(
            DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
            path.sourceInfo.adapterId,
            path.sourceInfo.id,
        ),
        ..Default::default()
    };
    // SAFETY: the header declares the type and size of the whole structure.
    if unsafe { DisplayConfigGetDeviceInfo(&raw mut source.header) } != 0 {
        return None;
    }
    let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME {
        header: header::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(
            DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            path.targetInfo.adapterId,
            path.targetInfo.id,
        ),
        ..Default::default()
    };
    // SAFETY: as above.
    if unsafe { DisplayConfigGetDeviceInfo(&raw mut target.header) } != 0 {
        return None;
    }
    let internal = [
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
    ]
    .contains(&target.outputTechnology);
    Some(MonitorModel {
        device: wide_text(&source.viewGdiDeviceName),
        model: wide_text(&target.monitorFriendlyDeviceName),
        internal,
    })
}

/// The screens in use, by GDI device name. Empty when Windows cannot say.
#[must_use]
pub fn monitor_models() -> Vec<MonitorModel> {
    let (mut paths, mut modes) = (0u32, 0u32);
    // SAFETY: valid out-pointers.
    let sized =
        unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) };
    if sized.is_err() {
        return Vec::new();
    }
    let mut path_list = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
    let mut mode_list = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
    // SAFETY: the buffers have the lengths passed in, which the call updates.
    let queried = unsafe {
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut paths,
            path_list.as_mut_ptr(),
            &mut modes,
            mode_list.as_mut_ptr(),
            None,
        )
    };
    if queried.is_err() {
        return Vec::new();
    }
    path_list
        .iter()
        .take(paths as usize)
        .filter_map(model_of)
        .collect()
}
