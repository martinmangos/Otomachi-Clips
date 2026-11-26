//! Windows startup registry management (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).

#![allow(unsafe_code)]

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APP_NAME: &str = "OtomachiClips";
const LEGACY_APP_NAME: &str = "ClipCore";

#[cfg(windows)]
pub fn is_autostart_enabled() -> Result<bool, String> {
    is_enabled_named(APP_NAME)
}

#[cfg(windows)]
pub fn set_autostart_enabled(enabled: bool) -> Result<(), String> {
    set_enabled_named(APP_NAME, enabled)
}

#[cfg(windows)]
fn is_enabled_named(name: &str) -> Result<bool, String> {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };
    use windows::core::HSTRING;

    let subkey = HSTRING::from(RUN_KEY);
    let value_name = HSTRING::from(name);
    let mut hkey = HKEY::default();

    // SAFETY: standard Win32 registry read query with valid out-pointer.
    let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &subkey, None, KEY_READ, &mut hkey) };
    if status.is_err() {
        return Ok(false);
    }

    let mut data_size = 0u32;
    // SAFETY: query presence of the value with valid open hkey.
    let query_status =
        unsafe { RegQueryValueExW(hkey, &value_name, None, None, None, Some(&mut data_size)) };
    // SAFETY: closing open registry key.
    unsafe {
        let _ = RegCloseKey(hkey);
    };

    Ok(query_status.is_ok())
}

#[cfg(windows)]
fn set_enabled_named(name: &str, enabled: bool) -> Result<(), String> {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
        RegOpenKeyExW, RegSetValueExW,
    };
    use windows::core::HSTRING;

    let subkey = HSTRING::from(RUN_KEY);
    let value_name = HSTRING::from(name);
    let mut hkey = HKEY::default();

    // SAFETY: standard Win32 registry write open with valid out-pointer.
    unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &subkey, None, KEY_SET_VALUE, &mut hkey) }
        .ok()
        .map_err(|e| format!("RegOpenKeyExW failed: {e}"))?;

    let result = if enabled {
        let exe = std::env::current_exe()
            .map_err(|e| format!("cannot determine current executable path: {e}"))?;
        let cmd = format!("\"{}\"", exe.display());
        let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is a live Vec<u16>; viewing it as bytes (len * 2) stays in
        // bounds, u8 has no alignment requirement, and `wide` outlives `bytes`.
        let bytes = unsafe {
            std::slice::from_raw_parts(
                wide.as_ptr() as *const u8,
                wide.len() * std::mem::size_of::<u16>(),
            )
        };
        // SAFETY: writing REG_SZ string value into open key.
        unsafe { RegSetValueExW(hkey, &value_name, None, REG_SZ, Some(bytes)) }
            .ok()
            .map_err(|e| format!("RegSetValueExW failed: {e}"))
    } else {
        // SAFETY: deleting value from open key.
        let del = unsafe { RegDeleteValueW(hkey, &value_name) };
        if del.is_err() && del.0 != 2 {
            // 2 = ERROR_FILE_NOT_FOUND
            Err(format!("RegDeleteValueW failed: error code {}", del.0))
        } else {
            Ok(())
        }
    };

    // SAFETY: closing open registry key.
    unsafe {
        let _ = RegCloseKey(hkey);
    };

    result
}

/// Moves the pre-rename `ClipCore` Run value to `OtomachiClips`. The new value is written
/// before the old one is removed, so a failed write never drops autostart.
#[cfg(windows)]
pub fn migrate_legacy_autostart() {
    if matches!(is_enabled_named(LEGACY_APP_NAME), Ok(true)) {
        match set_enabled_named(APP_NAME, true) {
            Ok(()) => {
                let _ = set_enabled_named(LEGACY_APP_NAME, false);
            }
            Err(e) => eprintln!("warning: could not migrate autostart value: {e}"),
        }
    }
}

#[cfg(not(windows))]
pub fn migrate_legacy_autostart() {}

#[cfg(not(windows))]
pub fn is_autostart_enabled() -> Result<bool, String> {
    Ok(false)
}

#[cfg(not(windows))]
pub fn set_autostart_enabled(_enabled: bool) -> Result<(), String> {
    Err("Autostart is only available on Windows".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deletes the throwaway registry value even if the test panics.
    #[cfg(windows)]
    struct Cleanup(String);

    #[cfg(windows)]
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = set_enabled_named(&self.0, false);
        }
    }

    #[test]
    #[cfg(windows)]
    fn autostart_toggle_roundtrip() {
        // Never touch the real "OtomachiClips" value.
        let name = format!("OtomachiClipsTest-{}", std::process::id());
        let _cleanup = Cleanup(name.clone());

        assert!(set_enabled_named(&name, false).is_ok());
        assert!(!is_enabled_named(&name).unwrap());

        assert!(set_enabled_named(&name, true).is_ok());
        assert!(is_enabled_named(&name).unwrap());

        assert!(set_enabled_named(&name, false).is_ok());
        assert!(!is_enabled_named(&name).unwrap());
    }
}
