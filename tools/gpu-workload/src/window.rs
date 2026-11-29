//! A borderless window whose client area is exactly the render size, so a clip
//! of it starts with the marker strip.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetSystemMetrics, MSG, PM_REMOVE,
    PeekMessageW, PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNOACTIVATE,
    ShowWindow, TranslateMessage, WM_DESTROY, WM_KEYDOWN, WM_QUIT, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, w};

const CLASS: PCWSTR = w!("OtomachiBenchWorkload");
/// `VK_ESCAPE`.
const ESCAPE: usize = 0x1B;

unsafe extern "system" fn procedure(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_DESTROY || (message == WM_KEYDOWN && w.0 == ESCAPE) {
        // SAFETY: posting a quit message from the window's own thread.
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    // SAFETY: the arguments are the ones Windows passed in.
    unsafe { DefWindowProcW(hwnd, message, w, l) }
}

/// Pixels of the primary screen. Call [`make_dpi_aware`] first.
#[must_use]
pub fn primary_screen() -> (u32, u32) {
    // SAFETY: plain metric query.
    let width = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    // SAFETY: as above.
    let height = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    (width.unsigned_abs(), height.unsigned_abs())
}

/// Sizes and positions in real pixels.
pub fn make_dpi_aware() {
    // SAFETY: documented constant, called before any window exists.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// A topmost window that never takes the keyboard focus, with its top left
/// corner at `at` (desktop pixels; (0, 0) is the primary screen's).
pub fn create(title: &str, width: u32, height: u32, at: (i32, i32)) -> windows::core::Result<HWND> {
    // SAFETY: module handle of this executable.
    let instance = unsafe { GetModuleHandleW(None) }?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(procedure),
        hInstance: instance.into(),
        lpszClassName: CLASS,
        ..Default::default()
    };
    // SAFETY: `class` is fully initialised and outlives the call.
    unsafe { RegisterClassW(&class) };
    let title = HSTRING::from(title);
    // SAFETY: registered class, valid strings and instance.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            CLASS,
            &title,
            WS_POPUP,
            at.0,
            at.1,
            i32::try_from(width).unwrap_or(i32::MAX),
            i32::try_from(height).unwrap_or(i32::MAX),
            None,
            None,
            Some(instance.into()),
            None,
        )
    }?;
    // SAFETY: a window this thread just created.
    let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    Ok(hwnd)
}

/// Handles pending messages; false once the window asked to quit.
#[must_use]
pub fn pump() -> bool {
    let mut message = MSG::default();
    loop {
        // SAFETY: `message` is a valid out-pointer.
        if !unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            return true;
        }
        if message.message == WM_QUIT {
            return false;
        }
        // SAFETY: a message returned by PeekMessageW.
        let _ = unsafe { TranslateMessage(&message) };
        // SAFETY: as above.
        unsafe { DispatchMessageW(&message) };
    }
}
