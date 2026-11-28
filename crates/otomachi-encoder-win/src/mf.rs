//! Small Media Foundation / COM helpers shared by the whole crate.

use std::mem::ManuallyDrop;

use otomachi_common::{Codec, OtomachiError};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, VARIANT_BOOL};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaBuffer, IMFMediaType, IMFSample, MF_VERSION, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFSTARTUP_FULL, MFShutdown, MFStartup, MFVideoFormat_AV1,
    MFVideoFormat_H264, MFVideoFormat_HEVC,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Variant::{
    VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL, VT_UI4,
};
use windows::core::{GUID, PWSTR};

/// `MFT_OUTPUT_STREAM_PROVIDES_SAMPLES` | `MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES`.
pub(crate) const MFT_PROVIDES_SAMPLES_MASK: u32 = 0x100 | 0x200;

pub(crate) fn enc_err(ctx: &str, e: &windows::core::Error) -> OtomachiError {
    OtomachiError::Encoding(format!("{ctx}: {e}"))
}

/// Media Foundation output subtype of `codec` (`MFVideoFormat_*`, mfapi.h).
pub(crate) const fn subtype(codec: Codec) -> GUID {
    match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::Hevc => MFVideoFormat_HEVC,
        Codec::Av1 => MFVideoFormat_AV1,
    }
}

pub(crate) fn variant_u32(v: u32) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_UI4,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 { ulVal: v },
            }),
        },
    }
}

pub(crate) fn variant_bool(v: bool) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_BOOL,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 {
                    boolVal: VARIANT_BOOL(if v { -1 } else { 0 }),
                },
            }),
        },
    }
}

/// Reads a string attribute of an activation object (CoTaskMem-allocated).
pub(crate) fn allocated_string(activate: &IMFActivate, key: &GUID) -> Option<String> {
    let mut pwstr = PWSTR::null();
    let mut len = 0u32;
    // SAFETY: out-pointers valid; on success the string is CoTaskMem-allocated.
    unsafe { activate.GetAllocatedString(key, &mut pwstr, &mut len) }.ok()?;
    // SAFETY: pwstr is a valid NUL-terminated string returned just above.
    let s = unsafe { pwstr.to_string() }.ok();
    // SAFETY: allocated by GetAllocatedString with CoTaskMemAlloc.
    unsafe { CoTaskMemFree(Some(pwstr.0.cast_const().cast())) };
    s
}

/// Moves the activation objects out of a `MFTEnum*` array and frees it.
///
/// # Safety
/// `array` must be null or the `count`-element array returned by `MFTEnumEx`
/// or `MFTEnum2`, not yet freed.
pub(crate) unsafe fn take_activates(
    array: *mut Option<IMFActivate>,
    count: u32,
) -> Vec<IMFActivate> {
    if array.is_null() {
        return Vec::new();
    }
    // SAFETY: the array holds `count` initialised entries that only we access.
    let slots = unsafe { std::slice::from_raw_parts_mut(array, count as usize) };
    // Each interface is moved out once, transferring its reference.
    let activates = slots.iter_mut().filter_map(Option::take).collect();
    // SAFETY: allocated with CoTaskMemAlloc and emptied above.
    unsafe { CoTaskMemFree(Some(array.cast_const().cast())) };
    activates
}

/// A new media type with the given GUID, 32-bit and 64-bit attributes.
pub(crate) fn media_type(
    guids: &[(GUID, GUID)],
    numbers: &[(GUID, u32)],
    pairs: &[(GUID, u64)],
) -> windows::core::Result<IMFMediaType> {
    // SAFETY: creating an empty media type.
    let ty = unsafe { MFCreateMediaType() }?;
    for (key, value) in guids {
        // SAFETY: attribute setter on a live media type.
        unsafe { ty.SetGUID(key, value) }?;
    }
    for (key, value) in numbers {
        // SAFETY: as above.
        unsafe { ty.SetUINT32(key, *value) }?;
    }
    for (key, value) in pairs {
        // SAFETY: as above.
        unsafe { ty.SetUINT64(key, *value) }?;
    }
    Ok(ty)
}

/// A system-memory buffer holding a copy of `bytes`.
fn memory_buffer(bytes: &[u8]) -> Result<IMFMediaBuffer, OtomachiError> {
    let len = u32::try_from(bytes.len())
        .map_err(|_| OtomachiError::Encoding("buffer too large".into()))?;
    // SAFETY: allocation has no preconditions.
    let buffer =
        unsafe { MFCreateMemoryBuffer(len) }.map_err(|e| enc_err("MFCreateMemoryBuffer", &e))?;
    let mut ptr = std::ptr::null_mut::<u8>();
    // SAFETY: valid out-pointer; unlocked below.
    unsafe { buffer.Lock(&mut ptr, None, None) }.map_err(|e| enc_err("buffer Lock", &e))?;
    // SAFETY: the locked buffer has room for `len` bytes and cannot overlap `bytes`.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
    // SAFETY: balances the Lock above.
    unsafe { buffer.Unlock() }.map_err(|e| enc_err("buffer Unlock", &e))?;
    // SAFETY: `len` bytes were written.
    unsafe { buffer.SetCurrentLength(len) }.map_err(|e| enc_err("SetCurrentLength", &e))?;
    Ok(buffer)
}

/// A sample holding a copy of `bytes` in system memory.
pub(crate) fn memory_sample(bytes: &[u8]) -> Result<IMFSample, OtomachiError> {
    let buffer = memory_buffer(bytes)?;
    // SAFETY: allocation has no preconditions.
    let sample = unsafe { MFCreateSample() }.map_err(|e| enc_err("MFCreateSample", &e))?;
    // SAFETY: both objects are valid; the sample keeps the buffer alive.
    unsafe { sample.AddBuffer(&buffer) }.map_err(|e| enc_err("AddBuffer", &e))?;
    Ok(sample)
}

/// Sets a sample's presentation time and duration, in 100 ns units.
pub(crate) fn set_sample_times(
    sample: &IMFSample,
    time_hns: i64,
    duration_hns: i64,
) -> Result<(), OtomachiError> {
    // SAFETY: property setter on a live sample.
    unsafe { sample.SetSampleTime(time_hns) }.map_err(|e| enc_err("SetSampleTime", &e))?;
    // SAFETY: as above.
    unsafe { sample.SetSampleDuration(duration_hns) }.map_err(|e| enc_err("SetSampleDuration", &e))
}

/// Calls `read` with the bytes of `sample` while its buffer is locked.
pub(crate) fn with_sample_bytes<T>(
    sample: &IMFSample,
    read: impl FnOnce(&[u8]) -> T,
) -> Result<T, OtomachiError> {
    // SAFETY: plain conversion on a live sample.
    let buffer = unsafe { sample.ConvertToContiguousBuffer() }
        .map_err(|e| enc_err("ConvertToContiguousBuffer", &e))?;
    let mut ptr = std::ptr::null_mut::<u8>();
    let mut len = 0u32;
    // SAFETY: valid out-pointers; unlocked below.
    unsafe { buffer.Lock(&mut ptr, None, Some(&mut len)) }
        .map_err(|e| enc_err("sample Lock", &e))?;
    // SAFETY: the locked buffer holds `len` readable bytes until Unlock.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
    let result = read(bytes);
    // SAFETY: balances the Lock; `bytes` is not used afterwards.
    unsafe { buffer.Unlock() }.map_err(|e| enc_err("sample Unlock", &e))?;
    Ok(result)
}

/// Owns the process-level COM / Media Foundation initialization.
///
/// `MFStartup` is refcounted and `MFShutdown` / `CoUninitialize` are balanced
/// in `Drop`.
pub(crate) struct MfRuntime {
    com_initialized: bool,
}

impl MfRuntime {
    pub(crate) fn start() -> Result<Self, OtomachiError> {
        // SAFETY: plain COM init; HRESULT is inspected below.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let com_initialized = if hr.is_ok() {
            true // S_OK or S_FALSE: balanced by CoUninitialize.
        } else if hr == RPC_E_CHANGED_MODE {
            false // Thread already in STA; MF still works, do not uninitialize.
        } else {
            return Err(OtomachiError::Encoding(format!("CoInitializeEx: {hr:?}")));
        };

        // SAFETY: MFStartup is refcounted; balanced by MFShutdown in Drop.
        if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) } {
            if com_initialized {
                // SAFETY: balances the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
            return Err(enc_err("MFStartup", &e));
        }
        Ok(Self { com_initialized })
    }
}

impl Drop for MfRuntime {
    fn drop(&mut self) {
        // SAFETY: balances the MFStartup done in `start`; the COM objects that
        // depend on it are released before this runs.
        let _ = unsafe { MFShutdown() };
        if self.com_initialized {
            // SAFETY: balances the successful CoInitializeEx done in `start`.
            unsafe { CoUninitialize() };
        }
    }
}
