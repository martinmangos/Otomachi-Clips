//! DXGI adapters: which GPU a D3D11 device runs on (ADR-031).

use std::fmt;

use otomachi_common::OtomachiError;
use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Device, ID3D11Multithread,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_GPU_PREFERENCE,
    DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, DXGI_GPU_PREFERENCE_MINIMUM_POWER, IDXGIAdapter,
    IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, IDXGIFactory6,
};
use windows::core::Interface;

/// Locally unique identifier of an adapter. Valid until the next reboot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdapterLuid {
    /// `LUID.HighPart`.
    pub high: i32,
    /// `LUID.LowPart`.
    pub low: u32,
}

impl AdapterLuid {
    /// The in-memory `LUID` layout, as `MFT_ENUM_ADAPTER_LUID` expects it.
    pub(crate) fn to_bytes(self) -> [u8; 8] {
        let mut bytes = [0; 8];
        bytes[..4].copy_from_slice(&self.low.to_le_bytes());
        bytes[4..].copy_from_slice(&self.high.to_le_bytes());
        bytes
    }
}

impl From<AdapterLuid> for otomachi_common::AdapterId {
    fn from(luid: AdapterLuid) -> Self {
        Self {
            high: luid.high,
            low: luid.low,
        }
    }
}

impl From<otomachi_common::AdapterId> for AdapterLuid {
    fn from(id: otomachi_common::AdapterId) -> Self {
        Self {
            high: id.high,
            low: id.low,
        }
    }
}

impl From<LUID> for AdapterLuid {
    fn from(luid: LUID) -> Self {
        Self {
            high: luid.HighPart,
            low: luid.LowPart,
        }
    }
}

impl fmt::Display for AdapterLuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:08x}:{:08x}", self.high, self.low)
    }
}

/// A graphics adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapter {
    /// DXGI description, e.g. "Intel(R) UHD Graphics".
    pub name: String,
    /// PCI vendor id (0x8086 Intel, 0x10DE NVIDIA, 0x1002 AMD).
    pub vendor_id: u32,
    /// PCI device id.
    pub device_id: u32,
    /// Identity used to enumerate this adapter's encoders.
    pub luid: AdapterLuid,
    /// User-mode driver version, e.g. "32.0.15.6109". What a PC can encode
    /// changes with it, unlike the LUID, which changes on every boot.
    pub driver: Option<String>,
}

impl fmt::Display for Adapter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} [{:04X}:{:04X}, LUID {}]",
            self.name, self.vendor_id, self.device_id, self.luid
        )
    }
}

fn dxgi_err(ctx: &str, e: &windows::core::Error) -> OtomachiError {
    OtomachiError::Device(format!("{ctx}: {e}"))
}

fn utf16_name(raw: &[u16]) -> String {
    let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
    String::from_utf16_lossy(&raw[..end])
}

/// The installed driver version, in Windows' dotted form.
fn driver_version(adapter: &IDXGIAdapter) -> Option<String> {
    // SAFETY: plain query; `IDXGIDevice` is the documented interface to ask for.
    let packed = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.ok()? as u64;
    Some(format_version(packed))
}

/// `a.b.c.d` from the four 16-bit parts, high first.
fn format_version(packed: u64) -> String {
    let part = |shift: u32| (packed >> shift) & 0xffff;
    format!("{}.{}.{}.{}", part(48), part(32), part(16), part(0))
}

impl AdapterLuid {
    /// The adapter as the GPU performance counters name it (`0x0000f281`).
    #[must_use]
    pub fn counter_name(self) -> String {
        format!("0x{:08x}", self.low)
    }
}

impl Adapter {
    /// The adapter `device` runs on.
    ///
    /// # Errors
    /// When DXGI cannot describe the device.
    pub fn of_device(device: &ID3D11Device) -> Result<Self, OtomachiError> {
        let dxgi: IDXGIDevice = device.cast().map_err(|e| dxgi_err("IDXGIDevice", &e))?;
        // SAFETY: plain query on a valid DXGI device.
        let adapter: IDXGIAdapter =
            unsafe { dxgi.GetAdapter() }.map_err(|e| dxgi_err("GetAdapter", &e))?;
        // SAFETY: plain query on a valid adapter.
        let desc = unsafe { adapter.GetDesc() }.map_err(|e| dxgi_err("GetDesc", &e))?;
        Ok(Self {
            name: utf16_name(&desc.Description),
            vendor_id: desc.VendorId,
            device_id: desc.DeviceId,
            luid: desc.AdapterLuid.into(),
            driver: driver_version(&adapter),
        })
    }
}

/// The hardware adapters with their DXGI handles, in DXGI order.
pub(crate) fn dxgi_adapters() -> Result<Vec<(Adapter, IDXGIAdapter1)>, OtomachiError> {
    // SAFETY: creating a factory has no preconditions.
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| dxgi_err("CreateDXGIFactory1", &e))?;
    let mut out = Vec::new();
    for index in 0.. {
        // SAFETY: an out-of-range index returns an error, which ends the loop.
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
            break;
        };
        // SAFETY: plain query on a valid adapter.
        let desc = unsafe { adapter.GetDesc1() }.map_err(|e| dxgi_err("GetDesc1", &e))?;
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        let driver = adapter.cast().ok().and_then(|a| driver_version(&a));
        out.push((
            Adapter {
                name: utf16_name(&desc.Description),
                vendor_id: desc.VendorId,
                device_id: desc.DeviceId,
                luid: desc.AdapterLuid.into(),
                driver,
            },
            adapter,
        ));
    }
    Ok(out)
}

/// The hardware adapters of this PC, in the order DXGI reports them to this
/// process (the first one is its default).
///
/// # Errors
/// When DXGI cannot enumerate adapters.
pub fn list_adapters() -> Result<Vec<Adapter>, OtomachiError> {
    Ok(dxgi_adapters()?.into_iter().map(|(a, _)| a).collect())
}

/// The two adapters Windows would give a program: the one it prefers for saving
/// power and the one it prefers for performance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuPair {
    /// `DXGI_GPU_PREFERENCE_MINIMUM_POWER`: the integrated one on a hybrid PC.
    pub power_saving: Adapter,
    /// `DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE`.
    pub high_performance: Adapter,
}

/// The first hardware adapter Windows offers under `preference`.
fn preferred(factory: &IDXGIFactory6, preference: DXGI_GPU_PREFERENCE) -> Option<Adapter> {
    for index in 0.. {
        // SAFETY: an out-of-range index returns an error, which ends the loop.
        let adapter: IDXGIAdapter1 =
            unsafe { factory.EnumAdapterByGpuPreference(index, preference) }.ok()?;
        // SAFETY: plain query on a valid adapter.
        let desc = unsafe { adapter.GetDesc1() }.ok()?;
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
            let driver = adapter.cast().ok().and_then(|a| driver_version(&a));
            return Some(Adapter {
                name: utf16_name(&desc.Description),
                vendor_id: desc.VendorId,
                device_id: desc.DeviceId,
                luid: desc.AdapterLuid.into(),
                driver,
            });
        }
    }
    None
}

/// `None` when this PC has nothing to choose between: one adapter serves both
/// preferences, or Windows cannot say.
///
/// # Errors
/// When DXGI cannot be reached.
pub fn gpu_pair() -> Result<Option<GpuPair>, OtomachiError> {
    // SAFETY: creating a factory has no preconditions.
    let factory: IDXGIFactory6 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| dxgi_err("CreateDXGIFactory1", &e))?;
    let power = preferred(&factory, DXGI_GPU_PREFERENCE_MINIMUM_POWER);
    let high = preferred(&factory, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE);
    Ok(match (power, high) {
        (Some(power_saving), Some(high_performance))
            if power_saving.luid != high_performance.luid =>
        {
            Some(GpuPair {
                power_saving,
                high_performance,
            })
        }
        _ => None,
    })
}

/// A D3D11 device configured like the capture's one (video support and
/// multithread protection), on `luid` or on the default adapter.
///
/// # Errors
/// When the adapter is gone or Direct3D cannot create the device.
pub fn video_device(luid: Option<AdapterLuid>) -> Result<ID3D11Device, OtomachiError> {
    let adapter = match luid {
        Some(luid) => Some(
            dxgi_adapters()?
                .into_iter()
                .find(|(a, _)| a.luid == luid)
                .map(|(_, handle)| handle)
                .ok_or_else(|| OtomachiError::Device(format!("no adapter with LUID {luid}")))?,
        ),
        None => None,
    };
    let adapter: Option<IDXGIAdapter> = adapter
        .map(|a| a.cast().map_err(|e| dxgi_err("IDXGIAdapter", &e)))
        .transpose()?;
    // An explicit adapter requires the "unknown" driver type.
    let driver = if adapter.is_some() {
        D3D_DRIVER_TYPE_UNKNOWN
    } else {
        D3D_DRIVER_TYPE_HARDWARE
    };
    let mut device: Option<ID3D11Device> = None;
    // SAFETY: the adapter outlives the call and `device` is a valid out-pointer.
    unsafe {
        D3D11CreateDevice(
            adapter.as_ref(),
            driver,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    }
    .map_err(|e| dxgi_err("D3D11CreateDevice", &e))?;
    let device = device.ok_or_else(|| OtomachiError::Device("no D3D11 device".into()))?;
    if let Ok(mt) = device.cast::<ID3D11Multithread>() {
        // SAFETY: plain flag set on a valid device.
        let _ = unsafe { mt.SetMultithreadProtected(true) };
    }
    Ok(device)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_versions_read_like_windows_shows_them() {
        let packed = (32_u64 << 48) | (15 << 16) | 6109;
        assert_eq!(format_version(packed), "32.0.15.6109");
    }
}
