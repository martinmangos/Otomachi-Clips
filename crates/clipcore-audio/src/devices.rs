//! Endpoint enumeration (`IMMDeviceEnumerator`) and resolution of [`AudioSource`].

use clipcore_common::ClipCoreError;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, EDataFlow, IMMDevice, IMMDeviceEnumerator, IMMEndpoint,
    MMDeviceEnumerator, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PropVariantClear, PropVariantToStringAlloc,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::core::{Interface, PCWSTR};

use crate::com::{ComGuard, audio_err, take_pwstr};
use crate::{AudioDeviceInfo, AudioSource, DeviceKind};

/// Lists the active endpoints of the given kind, marking the default one
/// (role `eConsole`).
///
/// Initialises COM on the calling thread if needed. An endpoint that cannot be
/// queried is skipped with a warning; a missing default is not an error.
pub fn list_devices(kind: DeviceKind) -> Result<Vec<AudioDeviceInfo>, ClipCoreError> {
    let _com = ComGuard::init()?;
    let enumerator = create_enumerator()?;
    let flow = data_flow(kind);

    // No default endpoint (e.g. no microphone) is a normal situation, not an error.
    let default_id = default_device(&enumerator, flow)
        .ok()
        .and_then(|device| device_id(&device).ok());

    // SAFETY: `flow` is a valid EDataFlow and DEVICE_STATE_ACTIVE a valid state mask.
    let collection = unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) }
        .map_err(|e| audio_err("EnumAudioEndpoints", &e))?;
    // SAFETY: `collection` is a valid IMMDeviceCollection returned above.
    let count = unsafe { collection.GetCount() }
        .map_err(|e| audio_err("IMMDeviceCollection::GetCount", &e))?;

    let mut devices = Vec::with_capacity(count as usize);
    for index in 0..count {
        // SAFETY: `index` is below the count reported by the collection.
        let device = match unsafe { collection.Item(index) } {
            Ok(device) => device,
            Err(e) => {
                tracing::warn!(index, error = %e, "skipping audio endpoint that cannot be opened");
                continue;
            }
        };
        let id = match device_id(&device) {
            Ok(id) => id,
            Err(e) => {
                tracing::warn!(index, error = %e, "skipping audio endpoint without ID");
                continue;
            }
        };
        let name = friendly_name(&device).unwrap_or_else(|e| {
            tracing::warn!(id = %id, error = %e, "audio endpoint without friendly name");
            id.clone()
        });
        let is_default = default_id.as_deref() == Some(id.as_str());
        devices.push(AudioDeviceInfo {
            id,
            name,
            is_default,
        });
    }
    Ok(devices)
}

/// A device opened for capture, and whether it must be captured in loopback mode.
pub(crate) struct ResolvedEndpoint {
    pub(crate) device: IMMDevice,
    /// `true` for render endpoints (captured with `AUDCLNT_STREAMFLAGS_LOOPBACK`).
    pub(crate) loopback: bool,
}

/// Resolves an [`AudioSource`] to an endpoint.
///
/// Loopback is decided by the endpoint's data flow: a render endpoint is always
/// captured in loopback, a capture endpoint directly.
pub(crate) fn resolve_endpoint(
    enumerator: &IMMDeviceEnumerator,
    source: &AudioSource,
) -> Result<ResolvedEndpoint, ClipCoreError> {
    let device = match source {
        AudioSource::SystemLoopback => default_device(enumerator, eRender)
            .map_err(|e| audio_err("no default render endpoint", &e))?,
        AudioSource::Microphone => default_device(enumerator, eCapture)
            .map_err(|e| audio_err("no default capture endpoint", &e))?,
        AudioSource::Device(id) => {
            let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: `wide` is NUL-terminated UTF-16 and lives for the whole call.
            unsafe { enumerator.GetDevice(PCWSTR(wide.as_ptr())) }
                .map_err(|e| audio_err("GetDevice", &e))?
        }
    };
    let flow = device_flow(&device)?;
    Ok(ResolvedEndpoint {
        device,
        loopback: flow == eRender,
    })
}

/// Creates the device enumerator. COM must be initialised on this thread.
pub(crate) fn create_enumerator() -> Result<IMMDeviceEnumerator, ClipCoreError> {
    // SAFETY: CLSID of the standard MMDevice enumerator; COM is initialised by the caller.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(|e| audio_err("create IMMDeviceEnumerator", &e))
}

fn data_flow(kind: DeviceKind) -> EDataFlow {
    match kind {
        DeviceKind::Render => eRender,
        DeviceKind::Capture => eCapture,
    }
}

fn default_device(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
) -> windows::core::Result<IMMDevice> {
    // SAFETY: `flow` and the role are valid enumeration constants.
    unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }
}

fn device_id(device: &IMMDevice) -> Result<String, ClipCoreError> {
    // SAFETY: `device` is a valid IMMDevice; the returned string is freed by `take_pwstr`.
    let text = unsafe { device.GetId() }.map_err(|e| audio_err("IMMDevice::GetId", &e))?;
    Ok(take_pwstr(text))
}

fn device_flow(device: &IMMDevice) -> Result<EDataFlow, ClipCoreError> {
    let endpoint: IMMEndpoint = device
        .cast()
        .map_err(|e| audio_err("query IMMEndpoint", &e))?;
    // SAFETY: `endpoint` is a valid IMMEndpoint obtained from a live device.
    unsafe { endpoint.GetDataFlow() }.map_err(|e| audio_err("IMMEndpoint::GetDataFlow", &e))
}

fn friendly_name(device: &IMMDevice) -> Result<String, ClipCoreError> {
    // SAFETY: STGM_READ requires no extra pointers.
    let store: IPropertyStore = unsafe { device.OpenPropertyStore(STGM_READ) }
        .map_err(|e| audio_err("OpenPropertyStore", &e))?;
    // SAFETY: the key is a static PROPERTYKEY valid for the call.
    let mut value: PROPVARIANT = unsafe { store.GetValue(&PKEY_Device_FriendlyName) }
        .map_err(|e| audio_err("IPropertyStore::GetValue", &e))?;
    // SAFETY: `value` is a valid PROPVARIANT owned by us; the call only reads it.
    let text = unsafe { PropVariantToStringAlloc(&value) };
    // SAFETY: `value` was returned by GetValue and is not used after this clear.
    let _ = unsafe { PropVariantClear(&mut value) };
    let text = text.map_err(|e| audio_err("PropVariantToStringAlloc", &e))?;
    Ok(take_pwstr(text))
}
