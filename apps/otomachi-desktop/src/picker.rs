//! Selector nativo de carpeta (Win32 `SHBrowseForFolderW`), sin plugins.

#![allow(unsafe_code)]

use tauri::WebviewWindow;

/// Window handle used as the dialog owner (0 = none).
pub fn owner_handle(window: &WebviewWindow) -> isize {
    #[cfg(windows)]
    {
        window.hwnd().map_or(0, |hwnd| hwnd.0 as isize)
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        0
    }
}

/// Blocks until the user picks a folder; `Ok(None)` on cancel. Run off the UI thread.
#[cfg(windows)]
pub fn pick_folder(owner: isize) -> Result<Option<String>, String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW,
        SHGetPathFromIDListW,
    };
    use windows::core::w;

    // SAFETY: plain Win32 calls on this thread; the PIDL is freed once.
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let info = BROWSEINFOW {
            hwndOwner: HWND(owner as *mut _),
            lpszTitle: w!("Carpeta para los clips"),
            ulFlags: BIF_NEWDIALOGSTYLE | BIF_RETURNONLYFSDIRS,
            ..Default::default()
        };
        let item = SHBrowseForFolderW(&info);
        let result = if item.is_null() {
            Ok(None)
        } else {
            let mut buf = [0u16; 260];
            let found = SHGetPathFromIDListW(item, &mut buf);
            CoTaskMemFree(Some(item as *const _));
            if found.as_bool() {
                let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                Ok(Some(String::from_utf16_lossy(&buf[..len])))
            } else {
                Err("No se pudo leer la carpeta elegida".to_string())
            }
        };
        if init.is_ok() {
            CoUninitialize();
        }
        result
    }
}

#[cfg(not(windows))]
pub fn pick_folder(_owner: isize) -> Result<Option<String>, String> {
    Err("El selector de carpeta solo existe en Windows".to_string())
}
