//! Shared COM helpers: per-thread initialisation, RAII release of memory
//! allocated by COM, and `PWSTR` conversion.

use std::ffi::c_void;

use clipcore_common::ClipCoreError;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::core::PWSTR;

/// Converts a `windows` error into `ClipCoreError::Audio` with context.
pub(crate) fn audio_err(context: &str, err: &windows::core::Error) -> ClipCoreError {
    ClipCoreError::Audio(format!("{context}: {err}"))
}

/// Initialises COM (multithreaded apartment) on the current thread.
///
/// Must be dropped on the same thread, after every COM object created on it.
pub(crate) struct ComGuard {
    /// `false` when COM was already initialised in another apartment model
    /// (`RPC_E_CHANGED_MODE`): we use it as-is and must not uninitialise it.
    balanced: bool,
}

impl ComGuard {
    pub(crate) fn init() -> Result<Self, ClipCoreError> {
        // SAFETY: no reserved argument (None) and a valid COINIT value; the call
        // only affects the calling thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == RPC_E_CHANGED_MODE {
            return Ok(Self { balanced: false });
        }
        if hr.is_err() {
            return Err(ClipCoreError::Audio(format!(
                "CoInitializeEx failed: {hr:?}"
            )));
        }
        // S_OK and S_FALSE both require a matching CoUninitialize.
        Ok(Self { balanced: true })
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.balanced {
            // SAFETY: balances the successful CoInitializeEx in `init` on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Frees a pointer allocated by the COM task allocator (`CoTaskMemAlloc`) when dropped.
pub(crate) struct TaskMem<T>(pub(crate) *mut T);

impl<T> Drop for TaskMem<T> {
    fn drop(&mut self) {
        // SAFETY: the pointer comes from an API documented to allocate with
        // CoTaskMemAlloc (GetMixFormat, GetId, PropVariantToStringAlloc), and
        // it is freed exactly once. CoTaskMemFree accepts NULL.
        unsafe { CoTaskMemFree(Some(self.0.cast::<c_void>().cast_const())) };
    }
}

/// Copies a COM-allocated UTF-16 string into a `String` and frees it.
pub(crate) fn take_pwstr(text: PWSTR) -> String {
    let _free = TaskMem(text.0);
    if text.is_null() {
        return String::new();
    }
    // SAFETY: non-null PWSTR returned by COM is a NUL-terminated UTF-16 string
    // that stays alive until `_free` runs at the end of this function.
    unsafe { text.to_string() }.unwrap_or_default()
}
