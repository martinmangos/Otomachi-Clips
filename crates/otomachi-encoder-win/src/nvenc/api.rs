//! Loading `nvEncodeAPI64.dll`, the function table, sessions and the codec probe.

use std::ffi::{CStr, c_char, c_void};
use std::sync::Arc;

use otomachi_common::{Codec, OtomachiError};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{GUID, HSTRING, Interface, s};

use super::sys::{self, NV_ENCODE_API_FUNCTION_LIST, NVENCSTATUS};

/// Calls an entry of the function table; `?` on a missing entry.
macro_rules! nv {
    ($api:expr, $f:ident($($a:expr),* $(,)?)) => {{
        let f = $api.fns.$f.ok_or_else(|| {
            OtomachiError::Encoding(concat!("NVENC: ", stringify!($f), " is missing").into())
        })?;
        f($($a),*)
    }};
}
pub(super) use nv;

/// The loaded DLL and its function table.
pub struct Api {
    dll: HMODULE,
    pub(super) fns: NV_ENCODE_API_FUNCTION_LIST,
    /// `(major, minor)` the driver supports at most.
    pub max_version: (u32, u32),
}

// SAFETY: the table is plain function pointers of a DLL kept loaded by `dll`;
// NVENC entry points are thread-safe per session and sessions are not shared.
unsafe impl Send for Api {}
// SAFETY: see above; the table is never mutated after creation.
unsafe impl Sync for Api {}

impl Drop for Api {
    fn drop(&mut self) {
        // SAFETY: balances the LoadLibraryW of `load_from`; nothing from the DLL
        // is used afterwards (sessions hold an `Arc<Api>`).
        let _ = unsafe { FreeLibrary(self.dll) };
    }
}

type GetMaxVersion = unsafe extern "C" fn(*mut u32) -> NVENCSTATUS;
type CreateInstance = unsafe extern "C" fn(*mut NV_ENCODE_API_FUNCTION_LIST) -> NVENCSTATUS;

impl Api {
    /// Loads the driver's DLL. The error says why NVENC is not available (no
    /// NVIDIA driver, driver older than the header, ...).
    ///
    /// # Errors
    /// A human-readable reason when the backend cannot be used.
    pub fn load() -> Result<Arc<Self>, String> {
        Self::load_from("nvEncodeAPI64.dll")
    }

    /// Like [`Self::load`] with an explicit library name (tests use a missing one).
    ///
    /// # Errors
    /// See [`Self::load`].
    pub fn load_from(name: &str) -> Result<Arc<Self>, String> {
        // SAFETY: plain library load by name; the NVIDIA DLL has no unsafe init contract.
        let dll = unsafe { LoadLibraryW(&HSTRING::from(name)) }
            .map_err(|e| format!("{name} not found ({e})"))?;
        // From here on `api` owns the handle and frees it on every error path.
        let mut api = Self {
            dll,
            // SAFETY: an all-zero table (null function pointers) is a valid value.
            fns: unsafe { std::mem::zeroed() },
            max_version: (0, 0),
        };
        // SAFETY: both symbols have the documented signatures (nvEncodeAPI.h).
        let (get_max, create): (GetMaxVersion, CreateInstance) = unsafe {
            let get_max = GetProcAddress(dll, s!("NvEncodeAPIGetMaxSupportedVersion"))
                .ok_or("NvEncodeAPIGetMaxSupportedVersion missing")?;
            let create = GetProcAddress(dll, s!("NvEncodeAPICreateInstance"))
                .ok_or("NvEncodeAPICreateInstance missing")?;
            (
                std::mem::transmute::<unsafe extern "system" fn() -> isize, GetMaxVersion>(get_max),
                std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateInstance>(create),
            )
        };
        let mut packed = 0u32;
        // SAFETY: valid out-pointer.
        let st = unsafe { get_max(&raw mut packed) };
        if st != sys::NV_ENC_SUCCESS {
            return Err(format!("NvEncodeAPIGetMaxSupportedVersion failed ({st})"));
        }
        api.max_version = (packed >> 4, packed & 0xF);
        if packed < sys::NVENC_API_VERSION_PACKED {
            return Err(format!(
                "driver NVENC API {}.{} is older than the {}.{} this build needs",
                api.max_version.0,
                api.max_version.1,
                sys::NVENCAPI_MAJOR_VERSION,
                sys::NVENCAPI_MINOR_VERSION
            ));
        }
        api.fns.version = sys::NV_ENCODE_API_FUNCTION_LIST_VER;
        // SAFETY: `fns` is a valid table with its version set.
        let st = unsafe { create(&raw mut api.fns) };
        if st != sys::NV_ENC_SUCCESS {
            return Err(format!("NvEncodeAPICreateInstance failed ({st})"));
        }
        Ok(Arc::new(api))
    }

    /// Opens an encode session on a D3D11 device.
    ///
    /// # Errors
    /// `Encoding` with the NVENC status (`OUT_OF_MEMORY` and
    /// `INCOMPATIBLE_CLIENT_KEY` usually mean the session limit was reached).
    pub fn open_session(self: &Arc<Self>, device: &ID3D11Device) -> Result<Session, OtomachiError> {
        // SAFETY: all-zero is valid for this plain C struct.
        let mut p: sys::NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS = unsafe { std::mem::zeroed() };
        p.version = sys::NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER;
        p.deviceType = sys::NV_ENC_DEVICE_TYPE_DIRECTX;
        p.device = device.as_raw();
        p.apiVersion = sys::NVENC_API_VERSION;
        let mut h: *mut c_void = std::ptr::null_mut();
        // SAFETY: `p` and `h` are valid for the call; `device` outlives it.
        let st = unsafe { nv!(self, nvEncOpenEncodeSessionEx(&raw mut p, &raw mut h)) };
        if st != sys::NV_ENC_SUCCESS {
            // A failed open may still leave a handle that must be destroyed.
            let e = self.error("nvEncOpenEncodeSessionEx", h, st);
            if !h.is_null() {
                // SAFETY: handle returned by the failed open.
                let _ = unsafe { nv!(self, nvEncDestroyEncoder(h)) };
            }
            return Err(e);
        }
        Ok(Session {
            api: Arc::clone(self),
            h,
        })
    }

    /// `Encoding` error for a failed call, with the driver's last error string.
    pub(super) fn error(&self, what: &str, enc: *mut c_void, status: NVENCSTATUS) -> OtomachiError {
        let mut detail = String::new();
        if !enc.is_null()
            && let Some(f) = self.fns.nvEncGetLastErrorString
        {
            // SAFETY: valid session handle; the returned string is NUL-terminated and
            // owned by the driver.
            let p: *const c_char = unsafe { f(enc) };
            if !p.is_null() {
                // SAFETY: non-null NUL-terminated string, read at once.
                let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
                if !s.is_empty() {
                    detail = format!(": {s}");
                }
            }
        }
        OtomachiError::Encoding(format!(
            "NVENC {what}: {} ({status}){detail}",
            status_name(status)
        ))
    }
}

fn status_name(s: NVENCSTATUS) -> &'static str {
    match s {
        sys::NV_ENC_ERR_NO_ENCODE_DEVICE => "NO_ENCODE_DEVICE",
        sys::NV_ENC_ERR_UNSUPPORTED_DEVICE => "UNSUPPORTED_DEVICE",
        sys::NV_ENC_ERR_INVALID_ENCODERDEVICE => "INVALID_ENCODERDEVICE",
        sys::NV_ENC_ERR_INVALID_DEVICE => "INVALID_DEVICE",
        sys::NV_ENC_ERR_DEVICE_NOT_EXIST => "DEVICE_NOT_EXIST",
        sys::NV_ENC_ERR_INVALID_PTR => "INVALID_PTR",
        sys::NV_ENC_ERR_INVALID_PARAM => "INVALID_PARAM",
        sys::NV_ENC_ERR_INVALID_CALL => "INVALID_CALL",
        sys::NV_ENC_ERR_OUT_OF_MEMORY => "OUT_OF_MEMORY",
        sys::NV_ENC_ERR_ENCODER_NOT_INITIALIZED => "ENCODER_NOT_INITIALIZED",
        sys::NV_ENC_ERR_UNSUPPORTED_PARAM => "UNSUPPORTED_PARAM",
        sys::NV_ENC_ERR_LOCK_BUSY => "LOCK_BUSY",
        sys::NV_ENC_ERR_NOT_ENOUGH_BUFFER => "NOT_ENOUGH_BUFFER",
        sys::NV_ENC_ERR_INVALID_VERSION => "INVALID_VERSION",
        sys::NV_ENC_ERR_MAP_FAILED => "MAP_FAILED",
        sys::NV_ENC_ERR_NEED_MORE_INPUT => "NEED_MORE_INPUT",
        sys::NV_ENC_ERR_ENCODER_BUSY => "ENCODER_BUSY",
        sys::NV_ENC_ERR_GENERIC => "GENERIC",
        sys::NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY => "INCOMPATIBLE_CLIENT_KEY",
        sys::NV_ENC_ERR_UNIMPLEMENTED => "UNIMPLEMENTED",
        sys::NV_ENC_ERR_RESOURCE_REGISTER_FAILED => "RESOURCE_REGISTER_FAILED",
        sys::NV_ENC_ERR_RESOURCE_NOT_REGISTERED => "RESOURCE_NOT_REGISTERED",
        sys::NV_ENC_ERR_RESOURCE_NOT_MAPPED => "RESOURCE_NOT_MAPPED",
        _ => "unknown status",
    }
}

/// An open encode session (destroyed on drop).
pub struct Session {
    pub(super) api: Arc<Api>,
    pub(super) h: *mut c_void,
}

// SAFETY: an NVENC session handle may be used from any one thread at a time;
// `Session` is not `Sync`, so that holds.
unsafe impl Send for Session {}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(f) = self.api.fns.nvEncDestroyEncoder {
            // SAFETY: valid handle, destroyed exactly once.
            let _ = unsafe { f(self.h) };
        }
    }
}

impl Session {
    pub(super) fn check(&self, what: &str, st: NVENCSTATUS) -> Result<(), OtomachiError> {
        if st == sys::NV_ENC_SUCCESS {
            Ok(())
        } else {
            Err(self.api.error(what, self.h, st))
        }
    }

    fn guids(&self) -> Result<Vec<GUID>, OtomachiError> {
        let mut n = 0u32;
        // SAFETY: valid session and out-pointers; the buffer holds `n` GUIDs.
        unsafe {
            self.check(
                "nvEncGetEncodeGUIDCount",
                nv!(self.api, nvEncGetEncodeGUIDCount(self.h, &raw mut n)),
            )?;
            let mut v = vec![GUID::zeroed(); n as usize];
            let mut got = 0u32;
            self.check(
                "nvEncGetEncodeGUIDs",
                nv!(
                    self.api,
                    nvEncGetEncodeGUIDs(self.h, v.as_mut_ptr(), n, &raw mut got)
                ),
            )?;
            v.truncate(got as usize);
            Ok(v)
        }
    }

    fn cap(&self, codec: GUID, what: sys::NV_ENC_CAPS) -> Result<i32, OtomachiError> {
        // SAFETY: all-zero is valid for this plain C struct.
        let mut p: sys::NV_ENC_CAPS_PARAM = unsafe { std::mem::zeroed() };
        p.version = sys::NV_ENC_CAPS_PARAM_VER;
        p.capsToQuery = what;
        let mut v = 0i32;
        // SAFETY: valid session, parameter block and out-pointer.
        unsafe {
            self.check(
                "nvEncGetEncodeCaps",
                nv!(
                    self.api,
                    nvEncGetEncodeCaps(self.h, codec, &raw mut p, &raw mut v)
                ),
            )?;
        }
        Ok(v)
    }
}

pub(super) fn codec_guid(codec: Codec) -> GUID {
    match codec {
        Codec::H264 => sys::NV_ENC_CODEC_H264_GUID,
        Codec::Hevc => sys::NV_ENC_CODEC_HEVC_GUID,
        Codec::Av1 => sys::NV_ENC_CODEC_AV1_GUID,
    }
}

/// One codec an adapter can encode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodecCaps {
    pub codec: Codec,
    pub max_width: u32,
    pub max_height: u32,
}

/// What NVENC reports for one adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caps {
    /// `(major, minor)` of the driver's NVENC API.
    pub api_version: (u32, u32),
    /// Codecs in the order H.264, HEVC, AV1 (only those the adapter has).
    pub codecs: Vec<CodecCaps>,
}

impl Caps {
    /// Does the adapter encode `codec`?
    #[must_use]
    pub fn supports(&self, codec: Codec) -> bool {
        self.codecs.iter().any(|c| c.codec == codec)
    }
}

/// Opens a throw-away session on `device` (a D3D11 device on the NVIDIA
/// adapter) and lists the codecs and their maximum size.
///
/// # Errors
/// `Encoding` when the session cannot be opened or queried.
pub fn probe(api: &Arc<Api>, device: &ID3D11Device) -> Result<Caps, OtomachiError> {
    let session = api.open_session(device)?;
    let guids = session.guids()?;
    let mut codecs = Vec::new();
    for codec in [Codec::H264, Codec::Hevc, Codec::Av1] {
        let g = codec_guid(codec);
        if guids.contains(&g) {
            codecs.push(CodecCaps {
                codec,
                max_width: u32::try_from(session.cap(g, sys::NV_ENC_CAPS_WIDTH_MAX)?).unwrap_or(0),
                max_height: u32::try_from(session.cap(g, sys::NV_ENC_CAPS_HEIGHT_MAX)?)
                    .unwrap_or(0),
            });
        }
    }
    Ok(Caps {
        api_version: api.max_version,
        codecs,
    })
}
