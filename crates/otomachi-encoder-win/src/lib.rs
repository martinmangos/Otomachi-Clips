//! Windows encoder backends.
//!
//! [`MfVideoEncoder`] is an H.264 / HEVC / AV1 encoder on top of Media
//! Foundation (ADR-021) implementing the `VideoEncoder` contract of ADR-008
//! (PTS in nanoseconds, Annex-B output for H.264/HEVC and OBU temporal units
//! for AV1, `codec_config()` = SPS/PPS, VPS/SPS/PPS or the AV1 sequence header).
//! `MfH264Encoder` is the old name, kept as an alias.
//!
//! Backend selection ([`MfVideoEncoder::with_preference`]):
//!
//! 1. If hardware is preferred, the hardware H.264 MFTs (NVENC, AMF, QuickSync)
//!    are tried in enumeration order. They are *asynchronous*: they are unlocked
//!    with `MF_TRANSFORM_ASYNC_UNLOCK` and driven by the events of
//!    `IMFMediaEventGenerator` (`METransformNeedInput`, `METransformHaveOutput`,
//!    `METransformDrainComplete`) instead of the synchronous ProcessInput /
//!    ProcessOutput loop.
//! 2. If hardware is not preferred, or every hardware candidate fails during
//!    initialization, the synchronous Microsoft software "H264 Encoder MFT" is
//!    used. HEVC and AV1 have no software fallback: without a hardware MFT
//!    they fail with `Unsupported`.
//!
//! [`list_video_encoders`] reports every encoder MFT of a codec with its vendor.
//!
//! Colour conversion: BGRA → NV12 using BT.709, limited (studio) range. On the
//! CPU see [`bgra_to_nv12`]; with a shared D3D11 device the video processor does
//! it (and the scaling) on the GPU, see [`MfVideoEncoder::with_gpu_device`]
//! (ADR-026 step 5). A hardware MFT takes the NV12 texture directly; a software
//! MFT takes NV12 read back to system memory (ADR-026 addendum).
#![cfg(windows)]
// Media Foundation / COM is only reachable through FFI; every `unsafe` block
// below carries a `// SAFETY:` justification.
#![allow(unsafe_code)]

/// Serializes tests that open hardware encoders: concurrent MFT/NVENC session
/// creation in one process makes the NVIDIA driver return INVALID_VERSION and
/// can crash.
#[cfg(test)]
pub(crate) fn hw_lock() -> std::sync::MutexGuard<'static, ()> {
    static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
    L.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

mod aac;
pub mod facade;
pub mod fault;
mod gpu;
pub mod nvenc;
pub use aac::{AAC_FRAME_SAMPLES, AacEncoder};
pub use facade::{Backend, WinVideoEncoder, nvenc_preset_for};
use gpu::{GpuConverter, Nv12Readback, POOL_SIZE};

use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use otomachi_capture::CapturedFrame;
use otomachi_common::{Codec, OtomachiError, Vendor};
use otomachi_encoder::{EncodedPacket, VideoEncoder};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Foundation::VARIANT_BOOL;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIDevice, IDXGIFactory1,
};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonBufferSize, CODECAPI_AVEncCommonMaxBitRate,
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonRateControlMode,
    CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode, ICodecAPI, IMFActivate,
    IMFAttributes, IMFMediaBuffer, IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFTransform,
    METransformDrainComplete, METransformHaveOutput, METransformNeedInput,
    MF_E_NO_EVENTS_AVAILABLE, MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_EVENT_FLAG_NO_WAIT, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG_SEQUENCE_HEADER,
    MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC,
    MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION, MFCreateAttributes, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFSTARTUP_FULL,
    MFSampleExtension_CleanPoint, MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_ADAPTER_LUID, MFT_ENUM_FLAG, MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_ENUM_HARDWARE_VENDOR_ID_Attribute,
    MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_END_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFT_REGISTER_TYPE_INFO, MFT_TRANSFORM_CLSID_Attribute, MFTEnum2, MFTEnumEx, MFVideoFormat_AV1,
    MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Variant::{
    VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL, VT_UI4,
};
use windows::core::{GUID, Interface};

/// `MFT_OUTPUT_STREAM_PROVIDES_SAMPLES` | `MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES`.
const MFT_PROVIDES_SAMPLES_MASK: u32 = 0x100 | 0x200;
/// `MFVideoInterlace_Progressive`.
const INTERLACE_PROGRESSIVE: u32 = 2;
/// `eAVEncH264VProfile_Main`.
const H264_PROFILE_MAIN: u32 = 77;
/// `eAVEncH265VProfile_Main_420_8` and `eAVEncAV1VProfile_Main_420_8`.
const MAIN_420_8_PROFILE: u32 = 1;
/// MF time unit: 100 ns.
const NS_PER_HNS: i64 = 100;
/// Raw `MediaEventType` values of the events driving asynchronous MFTs.
const EVT_NEED_INPUT: u32 = METransformNeedInput.0 as u32;
const EVT_HAVE_OUTPUT: u32 = METransformHaveOutput.0 as u32;
const EVT_DRAIN_COMPLETE: u32 = METransformDrainComplete.0 as u32;
/// Upper bound for waiting on an asynchronous encoder before reporting an error.
const ASYNC_TIMEOUT: Duration = Duration::from_secs(5);
/// Sleep between polls when an asynchronous encoder has no event pending.
const ASYNC_POLL_SLEEP: Duration = Duration::from_micros(200);

/// Encoder configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderSettings {
    /// Frame width in pixels (must be even).
    pub width: u32,
    /// Frame height in pixels (must be even).
    pub height: u32,
    /// Frames per second.
    pub fps: u32,
    /// Target average bitrate in kbit/s.
    pub bitrate_kbps: u32,
    /// Keyframe interval in frames (ADR-008: `fps` = 1 s GOP).
    pub gop_frames: u32,
    /// Output codec (default H.264).
    pub codec: Codec,
}

/// Media Foundation output subtype of `codec` (`MFVideoFormat_*`, mfapi.h).
fn mf_subtype(codec: Codec) -> GUID {
    match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::Hevc => MFVideoFormat_HEVC,
        Codec::Av1 => MFVideoFormat_AV1,
    }
}

/// Human-readable codec name for logs and errors.
fn codec_label(codec: Codec) -> &'static str {
    match codec {
        Codec::H264 => "H.264",
        Codec::Hevc => "HEVC",
        Codec::Av1 => "AV1",
    }
}

/// An encoder MFT found by [`list_video_encoders`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncoderInfo {
    /// Friendly name, e.g. "NVIDIA H.264 Encoder MFT".
    pub name: String,
    /// True for hardware MFTs (they report a hardware vendor id).
    pub hardware: bool,
    /// Vendor of the MFT. `otomachi_common::Vendor` has no "unknown" variant, so
    /// hardware MFTs of an unrecognised vendor are reported as
    /// `Vendor::Software`; check `hardware` first.
    pub vendor: Vendor,
    /// Packed LUID of the GPU the MFT runs on (`None` for software or when the
    /// driver does not say).
    pub adapter_luid: Option<u64>,
    /// Description of that GPU.
    pub adapter_name: Option<String>,
    /// Every LUID DXGI gives the same physical GPU (`adapter_luid` is the first).
    pub aliases: Vec<u64>,
}

impl EncoderInfo {
    /// Stable selection id (`nvenc:h264:<luid>`, `software:h264`). `None` when
    /// the encoder cannot be told apart: hardware without a known adapter, or a
    /// software MFT other than H.264.
    #[must_use]
    pub fn id(&self, codec: Codec) -> Option<String> {
        let vendor = if self.hardware {
            match self.vendor {
                Vendor::Nvenc => "nvenc",
                Vendor::Amf => "amd",
                Vendor::Intel => "qsv",
                Vendor::Software => "hw",
            }
        } else if codec == Codec::H264 {
            "software"
        } else {
            return None;
        };
        let luid = if self.hardware {
            Some(self.adapter_luid?)
        } else {
            None
        };
        Some(
            otomachi_common::EncoderId {
                vendor: vendor.into(),
                codec,
                luid,
            }
            .format(),
        )
    }
}

impl EncoderInfo {
    /// Does a stored id name this encoder, either by its own id or by another
    /// LUID of the same GPU (ids written by builds that listed the GPU twice)?
    #[must_use]
    pub fn matches(&self, codec: Codec, id: &str) -> bool {
        let Some(own) = self.id(codec) else {
            return false;
        };
        if own == id {
            return true;
        }
        let (Some(a), Some(b)) = (
            otomachi_common::EncoderId::parse(id),
            otomachi_common::EncoderId::parse(&own),
        ) else {
            return false;
        };
        a.vendor == b.vendor
            && a.codec == b.codec
            && a.luid.is_some_and(|l| self.aliases.contains(&l))
    }
}

/// Which encoder `MfVideoEncoder` must use (OBS-style selection, ADR-026).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EncoderChoice {
    /// First usable hardware MFT, preferring the capture adapter.
    #[default]
    Auto,
    /// The Microsoft software MFT (H.264 only).
    Software,
    /// Only hardware MFTs of the adapter with this packed LUID.
    Hardware { luid: u64 },
}

/// Lists the encoder MFTs of `codec` on this machine, hardware ones first.
///
/// # Errors
/// Fails if Media Foundation cannot start or cannot enumerate MFTs.
pub fn list_video_encoders(codec: Codec) -> Result<Vec<EncoderInfo>, OtomachiError> {
    let _mf = MfRuntime::start()?;
    let adapters = video_adapters();
    let ads: Vec<Ad> = adapters.iter().map(GpuAdapter::ad).collect();
    let mut out = Vec::new();
    let name_of = |act: &IMFActivate| {
        allocated_string(act, &MFT_FRIENDLY_NAME_Attribute)
            .unwrap_or_else(|| format!("unnamed {} MFT", codec_label(codec)))
    };
    // Hardware: enumerated once (MFTEnum2's LUID filter is ignored by drivers, so
    // a per-adapter query returns every MFT for every GPU); each MFT is then
    // paired only with the GPU(s) it really runs on. Several MFTs of one GPU
    // (two driver registrations) and several LUIDs of one GPU are one entry.
    let hw = MfVideoEncoder::enumerate(codec, hardware_enum_flags(), None)?;
    let keys: Vec<MftKey> = hw.iter().map(mft_key).collect();
    let groups = pair_mfts(&keys, &ads);
    log_enumeration(codec, &adapters, &hw, &keys, &groups);
    for (idx, luid) in groups {
        let i = idx[0];
        let ad = luid.and_then(|l| adapters.iter().find(|a| a.luid == l));
        let vendor_id = allocated_string(&hw[i], &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute);
        let mut vendor = vendor_id
            .as_deref()
            .map_or(Vendor::Software, vendor_from_id);
        if vendor == Vendor::Software {
            vendor = ad.map_or(Vendor::Software, |a| vendor_from_pci(a.vendor));
        }
        out.push(EncoderInfo {
            name: name_of(&hw[i]),
            hardware: true,
            vendor,
            adapter_luid: luid,
            adapter_name: ad.map(|a| a.name.clone()),
            aliases: luid.map(|l| gpu_luids(&ads, l)).unwrap_or_default(),
        });
    }
    // Software MFTs.
    let mut seen: Vec<GUID> = Vec::new();
    for act in MfVideoEncoder::enumerate(codec, all_enum_flags(), None)? {
        if allocated_string(&act, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute).is_some() {
            continue;
        }
        // SAFETY: CLSID query on an activation object from MFTEnumEx.
        if let Ok(clsid) = unsafe { act.GetGUID(&MFT_TRANSFORM_CLSID_Attribute) } {
            if seen.contains(&clsid) {
                continue;
            }
            seen.push(clsid);
        }
        out.push(EncoderInfo {
            name: name_of(&act),
            hardware: false,
            vendor: Vendor::Software,
            adapter_luid: None,
            adapter_name: None,
            aliases: Vec::new(),
        });
    }
    // One entry per selection id.
    let mut ids = Vec::new();
    out.retain(|e| match e.id(codec) {
        Some(id) if ids.contains(&id) => false,
        Some(id) => {
            ids.push(id);
            true
        }
        None => true,
    });
    Ok(out)
}

/// Logs the raw enumeration once per codec (the DXGI adapters once overall), so
/// a wrong encoder list can be diagnosed from the log.
fn log_enumeration(
    codec: Codec,
    adapters: &[GpuAdapter],
    hw: &[IMFActivate],
    keys: &[MftKey],
    groups: &[(Vec<usize>, Option<u64>)],
) {
    use std::sync::atomic::{AtomicU8, Ordering};
    static LOGGED: AtomicU8 = AtomicU8::new(0);
    let bit = match codec {
        Codec::H264 => 1,
        Codec::Hevc => 2,
        Codec::Av1 => 4,
    };
    let before = LOGGED.fetch_or(bit | 8, Ordering::Relaxed);
    if before & bit != 0 {
        return;
    }
    if before & 8 == 0 {
        for a in adapters {
            tracing::info!(
                name = %a.name,
                vendor = format_args!("{:#06x}", a.vendor),
                device = format_args!("{:#06x}", a.device),
                subsys = format_args!("{:#010x}", a.subsys),
                luid = format_args!("{:#x}", a.luid),
                flags = a.flags,
                "encoder-enum: DXGI adapter"
            );
        }
    }
    for (act, key) in hw.iter().zip(keys) {
        // SAFETY: CLSID query on an activation object from MFTEnumEx.
        let clsid = unsafe { act.GetGUID(&MFT_TRANSFORM_CLSID_Attribute) }.ok();
        tracing::info!(
            codec = codec_label(codec),
            name = %allocated_string(act, &MFT_FRIENDLY_NAME_Attribute).unwrap_or_default(),
            clsid = ?clsid,
            vendor_attr = %allocated_string(act, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute).unwrap_or_default(),
            adapter_luid = ?key.0.map(|l| format!("{l:#x}")),
            "encoder-enum: hardware MFT"
        );
    }
    for (idx, luid) in groups {
        tracing::info!(
            codec = codec_label(codec),
            luid = ?luid.map(|l| format!("{l:#x}")),
            mfts = ?idx,
            "encoder-enum: grouped entry"
        );
    }
}

/// `(MFT_ENUM_ADAPTER_LUID, PCI vendor from MFT_ENUM_HARDWARE_VENDOR_ID)` of an MFT.
type MftKey = (Option<u64>, Option<u32>);

/// `(luid, pci vendor, device id << 32 | subsystem id)` of a DXGI adapter.
type Ad = (u64, u32, u64);

fn mft_key(a: &IMFActivate) -> MftKey {
    // SAFETY: attribute query on a valid activation object.
    let luid = unsafe { a.GetUINT64(&MFT_ENUM_ADAPTER_LUID) }.ok();
    let vendor = allocated_string(a, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute)
        .and_then(|s| vendor_id_from_str(&s));
    (luid, vendor)
}

/// Every LUID of the physical GPU `luid` belongs to (same vendor, device and
/// subsystem id), in DXGI order; `[luid]` when it is unknown.
fn gpu_luids(ads: &[Ad], luid: u64) -> Vec<u64> {
    match ads.iter().find(|a| a.0 == luid) {
        Some(me) => ads
            .iter()
            .filter(|a| a.1 == me.1 && a.2 == me.2)
            .map(|a| a.0)
            .collect(),
        None => vec![luid],
    }
}

/// The first LUID of the GPU (the one DXGI lists first, which owns the display).
fn canon_luid(ads: &[Ad], luid: u64) -> u64 {
    gpu_luids(ads, luid)[0]
}

/// Canonical LUIDs of the GPUs a hardware MFT runs on: its reported LUID, or
/// else (no LUID, or one DXGI does not know) every GPU of its vendor. Never a
/// GPU of another vendor.
fn mft_adapters(mft: MftKey, ads: &[Ad]) -> Vec<u64> {
    let mut found: Vec<u64> = match mft {
        (Some(l), _) if ads.iter().any(|a| a.0 == l) => vec![canon_luid(ads, l)],
        (_, Some(v)) => ads
            .iter()
            .filter(|a| a.1 == v)
            .map(|a| canon_luid(ads, a.0))
            .collect(),
        _ => Vec::new(),
    };
    let mut seen = Vec::new();
    found.retain(|l| {
        let new = !seen.contains(l);
        seen.push(*l);
        new
    });
    found
}

/// `(indices into mfts, canonical adapter LUID)` groups, one per GPU (or, for
/// an MFT with no adapter, per vendor): every MFT of the GPU stays in the group
/// so activation can try them in order.
fn pair_mfts(mfts: &[MftKey], ads: &[Ad]) -> Vec<(Vec<usize>, Option<u64>)> {
    let mut out: Vec<(Vec<usize>, Option<u64>)> = Vec::new();
    let mut keys: Vec<(Option<u32>, Option<u64>)> = Vec::new();
    for (i, &m) in mfts.iter().enumerate() {
        let found = mft_adapters(m, ads);
        let luids: Vec<Option<u64>> = if found.is_empty() {
            vec![None]
        } else {
            found.into_iter().map(Some).collect()
        };
        for l in luids {
            let key = (if l.is_none() { m.1 } else { None }, l);
            match keys.iter().position(|k| *k == key) {
                Some(g) => out[g].0.push(i),
                None => {
                    keys.push(key);
                    out.push((vec![i], l));
                }
            }
        }
    }
    out
}

/// Non-software DXGI adapters.
fn video_adapters() -> Vec<GpuAdapter> {
    // SAFETY: plain DXGI factory/adapter queries.
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return Vec::new();
    };
    (0..)
        .map_while(|i| unsafe { factory.EnumAdapters1(i) }.ok())
        .filter_map(|a| {
            let d = unsafe { a.GetDesc1() }.ok()?;
            if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                return None;
            }
            let len = d.Description.iter().position(|&c| c == 0).unwrap_or(0);
            Some(GpuAdapter {
                luid: (u64::from(d.AdapterLuid.HighPart as u32) << 32)
                    | u64::from(d.AdapterLuid.LowPart),
                vendor: d.VendorId,
                device: d.DeviceId,
                subsys: d.SubSysId,
                flags: d.Flags,
                name: String::from_utf16_lossy(&d.Description[..len]),
            })
        })
        .collect()
}

fn vendor_from_pci(id: u32) -> Vendor {
    match id {
        0x10DE => Vendor::Nvenc,
        0x1002 => Vendor::Amf,
        0x8086 => Vendor::Intel,
        _ => Vendor::Software,
    }
}

/// Maps a PCI vendor id string (e.g. `VEN_10DE`) to a [`Vendor`].
fn vendor_from_id(id: &str) -> Vendor {
    let id = id.to_ascii_uppercase();
    if id.contains("VEN_10DE") {
        Vendor::Nvenc
    } else if id.contains("VEN_1002") {
        Vendor::Amf
    } else if id.contains("VEN_8086") {
        Vendor::Intel
    } else {
        Vendor::Software
    }
}

/// Adapter that owns the shared D3D11 device: packed LUID, PCI vendor id, name.
struct GpuAdapter {
    luid: u64,
    vendor: u32,
    device: u32,
    subsys: u32,
    flags: u32,
    name: String,
}

impl GpuAdapter {
    fn ad(&self) -> Ad {
        (
            self.luid,
            self.vendor,
            (u64::from(self.device) << 32) | u64::from(self.subsys),
        )
    }
}

fn gpu_adapter(device: &ID3D11Device) -> Option<GpuAdapter> {
    let dxgi: IDXGIDevice = device.cast().ok()?;
    // SAFETY: plain COM getters on a live device.
    let desc = unsafe { dxgi.GetAdapter().ok()?.GetDesc().ok()? };
    let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(0);
    Some(GpuAdapter {
        luid: (u64::from(desc.AdapterLuid.HighPart as u32) << 32)
            | u64::from(desc.AdapterLuid.LowPart),
        vendor: desc.VendorId,
        device: desc.DeviceId,
        subsys: desc.SubSysId,
        flags: 0,
        name: String::from_utf16_lossy(&desc.Description[..len]),
    })
}

/// PCI vendor id from an MFT's `VEN_xxxx` hardware vendor string.
fn vendor_id_from_str(id: &str) -> Option<u32> {
    let i = id.to_ascii_uppercase().find("VEN_")? + 4;
    u32::from_str_radix(id.get(i..i + 4)?, 16).ok()
}

/// Does the MFT run on the adapter? The LUID decides when the MFT reports one;
/// otherwise the vendor id (weaker: two GPUs of one vendor are not told apart).
fn on_adapter(mft: (Option<u64>, Option<u32>), luid: u64, vendor: u32) -> bool {
    match mft {
        (Some(l), _) => l == luid,
        (None, Some(v)) => v == vendor,
        (None, None) => false,
    }
}

/// Indices of `mfts` (`(luid, vendor)` each) with those on the adapter first;
/// the relative order inside each group is kept.
fn order_by_adapter(mfts: &[(Option<u64>, Option<u32>)], luid: u64, vendor: u32) -> Vec<usize> {
    let (mut first, rest): (Vec<usize>, Vec<usize>) =
        (0..mfts.len()).partition(|&i| on_adapter(mfts[i], luid, vendor));
    first.extend(rest);
    first
}

/// Reorders `acts` so hardware MFTs on the capture adapter are tried first.
fn prefer_adapter(acts: Vec<IMFActivate>, device: &ID3D11Device) -> Vec<IMFActivate> {
    let Some(ad) = gpu_adapter(device) else {
        return acts;
    };
    let info: Vec<_> = acts
        .iter()
        .map(|a| {
            // SAFETY: attribute query on a valid activation object.
            let luid = unsafe { a.GetUINT64(&MFT_ENUM_ADAPTER_LUID) }.ok();
            let vendor = allocated_string(a, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute)
                .and_then(|s| vendor_id_from_str(&s));
            (luid, vendor)
        })
        .collect();
    let order = order_by_adapter(&info, ad.luid, ad.vendor);
    let matched = order
        .first()
        .is_some_and(|&i| on_adapter(info[i], ad.luid, ad.vendor));
    let mut slots: Vec<Option<IMFActivate>> = acts.into_iter().map(Some).collect();
    let sorted: Vec<IMFActivate> = order.iter().filter_map(|&i| slots[i].take()).collect();
    tracing::info!(
        adapter = %ad.name,
        vendor = format_args!("{:#06x}", ad.vendor),
        mft = %sorted.first().and_then(|a| allocated_string(a, &MFT_FRIENDLY_NAME_Attribute)).unwrap_or_default(),
        matches_adapter = matched,
        "encoder adapter selection"
    );
    sorted
}

/// Hardware MFTs, synchronous or asynchronous.
fn hardware_enum_flags() -> MFT_ENUM_FLAG {
    MFT_ENUM_FLAG_HARDWARE
        | MFT_ENUM_FLAG_SYNCMFT
        | MFT_ENUM_FLAG_ASYNCMFT
        | MFT_ENUM_FLAG_SORTANDFILTER
}

/// Synchronous H.264 MFTs (the Microsoft software encoder).
fn software_enum_flags() -> MFT_ENUM_FLAG {
    MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER
}

/// Every MFT, hardware or software, synchronous or asynchronous.
fn all_enum_flags() -> MFT_ENUM_FLAG {
    MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER
}

fn variant_u32(v: u32) -> VARIANT {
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

/// CBR rate control: mode, mean = max bitrate and a 1 s VBV buffer, in the
/// units ICodecAPI expects (bit/s, bits).
fn cbr_params(kbps: u32) -> [(&'static str, windows::core::GUID, u32); 4] {
    let bps = kbps.saturating_mul(1000);
    [
        ("mode", CODECAPI_AVEncCommonRateControlMode, 0), // eAVEncCommonRateControlMode_CBR
        ("mean", CODECAPI_AVEncCommonMeanBitRate, bps),
        ("max", CODECAPI_AVEncCommonMaxBitRate, bps),
        ("buffer", CODECAPI_AVEncCommonBufferSize, bps),
    ]
}

fn variant_bool(v: bool) -> VARIANT {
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

fn enc_err(ctx: &str, e: &windows::core::Error) -> OtomachiError {
    OtomachiError::Encoding(format!("{ctx}: {e}"))
}

/// Reads a string attribute of an activation object (CoTaskMem-allocated).
fn allocated_string(activate: &IMFActivate, key: &GUID) -> Option<String> {
    let mut pwstr = windows::core::PWSTR::null();
    let mut len = 0u32;
    // SAFETY: out-pointers valid; on success the string is CoTaskMem-allocated.
    unsafe { activate.GetAllocatedString(key, &mut pwstr, &mut len) }.ok()?;
    // SAFETY: pwstr is a valid NUL-terminated string returned just above.
    let s = unsafe { pwstr.to_string() }.ok();
    // SAFETY: allocated by GetAllocatedString with CoTaskMemAlloc.
    unsafe { CoTaskMemFree(Some(pwstr.0.cast_const().cast())) };
    s
}

/// Converts tightly packed BGRA (`w*4` bytes per row) to NV12
/// (`w*h` Y bytes followed by interleaved UV at 2x2 subsampling).
///
/// Uses BT.709 coefficients with limited range (Y 16..235, UV 16..240).
/// Chroma is computed from the average of each 2x2 block. `w` and `h` must be
/// even and `bgra.len() >= w*h*4`; otherwise the function panics.
#[must_use]
pub fn bgra_to_nv12(bgra: &[u8], w: usize, h: usize) -> Vec<u8> {
    assert!(w % 2 == 0 && h % 2 == 0, "dimensions must be even");
    assert!(bgra.len() >= w * h * 4, "BGRA buffer too small");
    let mut out = vec![0u8; w * h * 3 / 2];
    if out.is_empty() {
        return out;
    }
    let (y_plane, uv_plane) = out.split_at_mut(w * h);
    let row_bytes = w * 4;

    // Two source rows at a time: they share one chroma row, and each 2x2 block
    // is read once for both its luma samples and its chroma average. All
    // arithmetic is the same 16.16 fixed-point as the original per-pixel code,
    // so the output is bit-identical.
    for ((pair, y_pair), uv_row) in bgra
        .chunks_exact(2 * row_bytes)
        .zip(y_plane.chunks_exact_mut(2 * w))
        .zip(uv_plane.chunks_exact_mut(w))
    {
        let (src_top, src_bottom) = pair.split_at(row_bytes);
        let (y_top, y_bottom) = y_pair.split_at_mut(w);
        let quads = src_top.chunks_exact(8).zip(src_bottom.chunks_exact(8));
        let luma_out = y_top.chunks_exact_mut(2).zip(y_bottom.chunks_exact_mut(2));
        for (((top, bottom), (yt, yb)), uv) in quads.zip(luma_out).zip(uv_row.chunks_exact_mut(2)) {
            // Fixed-size views (chunks are exactly 8 bytes): no bounds checks below.
            let top: &[u8; 8] = top.try_into().expect("chunk of 8 bytes");
            let bottom: &[u8; 8] = bottom.try_into().expect("chunk of 8 bytes");
            let p00 = bgra_rgb(top, 0);
            let p01 = bgra_rgb(top, 4);
            let p10 = bgra_rgb(bottom, 0);
            let p11 = bgra_rgb(bottom, 4);
            yt[0] = luma_bt709(p00);
            yt[1] = luma_bt709(p01);
            yb[0] = luma_bt709(p10);
            yb[1] = luma_bt709(p11);

            let sum = |c: usize| p00[c] + p01[c] + p10[c] + p11[c];
            let avg = [(sum(0) + 2) / 4, (sum(1) + 2) / 4, (sum(2) + 2) / 4];
            uv[0] = chroma_cb(avg);
            uv[1] = chroma_cr(avg);
        }
    }
    out
}

/// Horizontal bilinear taps of one destination column: source columns `x0`,
/// `x1` and the weight of `x1` in 0..=256.
#[derive(Clone, Copy)]
struct Tap {
    i0: usize,
    i1: usize,
    w: i32,
}

/// Taps for `dst` samples taken from `src` (pixel-centre aligned, edge clamped).
/// `stride` multiplies the indices (4 for BGRA columns, 1 for rows).
fn bilinear_taps(src: usize, dst: usize, stride: usize) -> Vec<Tap> {
    (0..dst)
        .map(|d| {
            // Source coordinate (d + 0.5) * src/dst - 0.5, in units of 1/(2*dst).
            let num = ((2 * d + 1) * src) as i64 - dst as i64;
            let den = 2 * dst as i64;
            if num <= 0 {
                return Tap { i0: 0, i1: 0, w: 0 };
            }
            let i0 = ((num / den) as usize).min(src - 1);
            let i1 = (i0 + 1).min(src - 1);
            Tap {
                i0: i0 * stride,
                i1: i1 * stride,
                w: ((num % den) * 256 / den) as i32,
            }
        })
        .collect()
}

/// Scales tightly packed BGRA `sw`x`sh` to `dw`x`dh` (bilinear) and converts it
/// to NV12 in one pass over the output, so no intermediate full frame exists.
///
/// Same colour conversion as [`bgra_to_nv12`] (BT.709 limited range, chroma from
/// the 2x2 block of scaled pixels). With `(sw, sh) == (dw, dh)` it is exactly
/// [`bgra_to_nv12`]. `dw`/`dh` must be even and non-zero. Plain bilinear
/// aliases above ~2x downscale; OtomachiClips only goes down to 1280x720 from at most
/// 4K-ish sources, where the ratio stays near 1.5x.
///
/// # Panics
/// If a dimension is zero or odd (`dw`, `dh`), or `bgra` is too short.
#[must_use]
pub fn bgra_scale_to_nv12(bgra: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    if (sw, sh) == (dw, dh) {
        return bgra_to_nv12(bgra, dw, dh);
    }
    assert!(
        dw > 0 && dh > 0 && dw % 2 == 0 && dh % 2 == 0,
        "output must be even"
    );
    assert!(sw > 0 && sh > 0, "source must not be empty");
    assert!(bgra.len() >= sw * sh * 4, "BGRA buffer too small");
    let cols = bilinear_taps(sw, dw, 4);
    let rows = bilinear_taps(sh, dh, 1);
    let src_row = sw * 4;
    let mut out = vec![0u8; dw * dh * 3 / 2];
    let (y_plane, uv_plane) = out.split_at_mut(dw * dh);

    // One destination row of RGB (r, g, b per pixel).
    let scale_row = |dy: usize, buf: &mut [[i32; 3]]| {
        let Tap {
            i0: y0,
            i1: y1,
            w: wy,
        } = rows[dy];
        let top = &bgra[y0 * src_row..(y0 + 1) * src_row];
        let bottom = &bgra[y1 * src_row..(y1 + 1) * src_row];
        let (wy0, wy1) = (256 - wy, wy);
        for (px, c) in buf.iter_mut().zip(&cols) {
            let (w0, w1) = (256 - c.w, c.w);
            // One bounds-checked 4-byte read per tap instead of one per channel.
            let tap = |row: &[u8], i: usize| -> [i32; 3] {
                let p: &[u8; 4] = row[i..i + 4].try_into().expect("4 bytes");
                [i32::from(p[2]), i32::from(p[1]), i32::from(p[0])]
            };
            let (a, b) = (tap(top, c.i0), tap(top, c.i1));
            let (d, e) = (tap(bottom, c.i0), tap(bottom, c.i1));
            for k in 0..3 {
                let t = a[k] * w0 + b[k] * w1;
                let u = d[k] * w0 + e[k] * w1;
                px[k] = (t * wy0 + u * wy1 + 32_768) >> 16;
            }
        }
    };

    let mut r0 = vec![[0i32; 3]; dw];
    let mut r1 = vec![[0i32; 3]; dw];
    for (cy, uv_row) in uv_plane.chunks_exact_mut(dw).enumerate() {
        scale_row(2 * cy, &mut r0);
        scale_row(2 * cy + 1, &mut r1);
        let (y_top, y_bottom) = y_plane[2 * cy * dw..(2 * cy + 2) * dw].split_at_mut(dw);
        for x in 0..dw / 2 {
            let (a, b, c, d) = (r0[2 * x], r0[2 * x + 1], r1[2 * x], r1[2 * x + 1]);
            y_top[2 * x] = luma_bt709(a);
            y_top[2 * x + 1] = luma_bt709(b);
            y_bottom[2 * x] = luma_bt709(c);
            y_bottom[2 * x + 1] = luma_bt709(d);
            let avg = |k: usize| (a[k] + b[k] + c[k] + d[k] + 2) / 4;
            let avg = [avg(0), avg(1), avg(2)];
            uv_row[2 * x] = chroma_cb(avg);
            uv_row[2 * x + 1] = chroma_cr(avg);
        }
    }
    out
}

/// Reads the pixel at byte offset `i` of a BGRA slice as `[r, g, b]`.
#[inline]
fn bgra_rgb(px: &[u8], i: usize) -> [i32; 3] {
    [i32::from(px[i + 2]), i32::from(px[i + 1]), i32::from(px[i])]
}

/// BT.709 limited-range luma, 16.16 fixed point.
#[inline]
fn luma_bt709([r, g, b]: [i32; 3]) -> u8 {
    let v = (11_966 * r + 40_254 * g + 4_064 * b + 32_768) >> 16;
    (v + 16).clamp(0, 255) as u8
}

/// BT.709 limited-range Cb, 16.16 fixed point.
#[inline]
fn chroma_cb([r, g, b]: [i32; 3]) -> u8 {
    let v = (-6_593 * r - 22_190 * g + 28_784 * b + 32_768) >> 16;
    (v + 128).clamp(0, 255) as u8
}

/// BT.709 limited-range Cr, 16.16 fixed point.
#[inline]
fn chroma_cr([r, g, b]: [i32; 3]) -> u8 {
    let v = (28_784 * r - 26_142 * g - 2_641 * b + 32_768) >> 16;
    (v + 128).clamp(0, 255) as u8
}

/// Copies an NV12 frame into a system-memory Media Foundation buffer.
fn nv12_memory_buffer(nv12: &[u8]) -> Result<IMFMediaBuffer, OtomachiError> {
    let len =
        u32::try_from(nv12.len()).map_err(|_| OtomachiError::Encoding("frame too large".into()))?;
    // SAFETY: the buffer is locked, written within its `len` capacity and unlocked.
    unsafe {
        let buf = MFCreateMemoryBuffer(len).map_err(|e| enc_err("MFCreateMemoryBuffer", &e))?;
        let mut ptr = std::ptr::null_mut::<u8>();
        buf.Lock(&mut ptr, None, None)
            .map_err(|e| enc_err("buffer Lock", &e))?;
        std::ptr::copy_nonoverlapping(nv12.as_ptr(), ptr, nv12.len());
        buf.Unlock().map_err(|e| enc_err("buffer Unlock", &e))?;
        buf.SetCurrentLength(len)
            .map_err(|e| enc_err("SetCurrentLength", &e))?;
        Ok(buf)
    }
}

/// Returns true if an Annex-B stream contains a NAL unit of type `nal_type`.
#[must_use]
pub fn contains_nal(data: &[u8], nal_type: u8) -> bool {
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            if data[i + 3] & 0x1f == nal_type {
                return true;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    false
}

/// Annex-B NAL units (header byte included) of `data`.
fn annexb_nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i..i + 3] == [0, 0, 1] {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut nals = Vec::with_capacity(starts.len());
    for (k, &begin) in starts.iter().enumerate() {
        let mut end = starts.get(k + 1).map_or(data.len(), |&next| next - 3);
        while end > begin && data[end - 1] == 0 {
            end -= 1;
        }
        if end > begin {
            nals.push(&data[begin..end]);
        }
    }
    nals
}

/// HEVC `nal_unit_type` (`(byte0 >> 1) & 0x3f`).
fn hevc_nal_type(nal: &[u8]) -> u8 {
    (nal[0] >> 1) & 0x3f
}

/// Walks the OBUs of an AV1 temporal unit (low-overhead format) and returns
/// `(obu_type, obu_bytes_with_size_field)`; stops at the first malformed OBU.
fn av1_obus(data: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        let first = data[pos];
        let header_len = if first & 0x04 != 0 { 2 } else { 1 };
        let mut cursor = pos + header_len;
        let len = if first & 0x02 != 0 {
            let mut value = 0usize;
            let mut shift = 0;
            loop {
                let Some(&byte) = data.get(cursor) else {
                    return out;
                };
                cursor += 1;
                value |= usize::from(byte & 0x7f) << shift;
                shift += 7;
                if byte & 0x80 == 0 || shift > 28 {
                    break;
                }
            }
            value
        } else {
            data.len().saturating_sub(cursor)
        };
        let Some(end) = cursor.checked_add(len).filter(|&e| e <= data.len()) else {
            return out;
        };
        // Header + size field + payload, exactly as in the stream.
        out.push(((first >> 3) & 0x0f, data[pos..end].to_vec()));
        pos = end;
    }
    out
}

/// Length of the IVF framing in front of an AV1 output sample (0 if none).
/// The Intel AV1 MFT wraps its output in IVF: each temporal unit follows a
/// 12-byte frame header (payload size as u32 LE, then a u64 timestamp), and the
/// first sample also starts with the `DKIF` file header.
fn ivf_prefix_len(data: &[u8]) -> usize {
    let file_header = match data {
        // The file header stores its own length at offset 6.
        [b'D', b'K', b'I', b'F', _, _, lo, hi, ..] => usize::from(u16::from_le_bytes([*lo, *hi])),
        _ => 0,
    };
    let frame = data.get(file_header..).unwrap_or_default();
    match frame.split_first_chunk::<12>() {
        // Only when the declared size matches exactly what follows.
        Some(([a, b, c, d, ..], unit))
            if usize::try_from(u32::from_le_bytes([*a, *b, *c, *d])) == Ok(unit.len()) =>
        {
            file_header + 12
        }
        _ => 0,
    }
}

/// Keyframe test on the bitstream, used when the MFT does not set `CleanPoint`.
fn bitstream_is_keyframe(codec: Codec, data: &[u8]) -> bool {
    match codec {
        Codec::H264 => contains_nal(data, 5),
        // IDR_W_RADL, IDR_N_LP, CRA.
        Codec::Hevc => annexb_nals(data)
            .iter()
            .any(|n| n.len() >= 2 && (19..=21).contains(&hevc_nal_type(n))),
        // Encoders repeat the sequence header at every key frame.
        Codec::Av1 => av1_obus(data).iter().any(|(kind, _)| *kind == 1),
    }
}

/// Codec configuration found in-band in a keyframe (fallback when the MFT
/// does not expose `MF_MT_MPEG_SEQUENCE_HEADER`): Annex-B parameter sets for
/// H.264 (7, 8) and HEVC (32, 33, 34), the sequence header OBU for AV1.
fn inband_codec_config(codec: Codec, data: &[u8]) -> Option<Vec<u8>> {
    let cfg = match codec {
        Codec::H264 | Codec::Hevc => {
            let mut out = Vec::new();
            for nal in annexb_nals(data) {
                let ty = if codec == Codec::H264 {
                    nal[0] & 0x1f
                } else if nal.len() >= 2 {
                    hevc_nal_type(nal)
                } else {
                    continue;
                };
                let is_param_set = if codec == Codec::H264 {
                    matches!(ty, 7 | 8)
                } else {
                    matches!(ty, 32..=34)
                };
                if is_param_set {
                    out.extend_from_slice(&[0, 0, 0, 1]);
                    out.extend_from_slice(nal);
                }
            }
            out
        }
        Codec::Av1 => av1_obus(data)
            .into_iter()
            .find(|(kind, _)| *kind == 1)
            .map(|(_, obu)| obu)
            .unwrap_or_default(),
    };
    (!cfg.is_empty()).then_some(cfg)
}

/// Owns the process-level COM / Media Foundation initialization.
///
/// `MFStartup` is refcounted and `MFShutdown` / `CoUninitialize` are balanced
/// in `Drop`.
struct MfRuntime {
    com_initialized: bool,
}

impl MfRuntime {
    fn start() -> Result<Self, OtomachiError> {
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
        // SAFETY: balances the MFStartup / CoInitializeEx done in `start`; the
        // COM objects that depend on them are released before this runs.
        unsafe {
            let _ = MFShutdown();
            if self.com_initialized {
                CoUninitialize();
            }
        }
    }
}

/// Former name of [`MfVideoEncoder`] (it started as H.264-only).
pub type MfH264Encoder = MfVideoEncoder;

/// Result of asking an MFT for one output sample.
enum OutputStep {
    Packet(EncodedPacket),
    /// Nothing to emit right now; ask again (e.g. after a stream change).
    Continue,
    /// The MFT needs more input before it can produce output.
    Idle,
}

/// Video encoder backed by a Media Foundation transform (hardware async or
/// software sync, see the module docs).
pub struct MfVideoEncoder {
    settings: EncoderSettings,
    // Field order matters: `Drop` shuts the transform down first, the other
    // COM objects are released in declaration order, and `_mf` (MFShutdown)
    // is last.
    transform: Option<IMFTransform>,
    /// Event source; `Some` only for asynchronous MFTs.
    events: Option<IMFMediaEventGenerator>,
    codec_api: Option<ICodecAPI>,
    /// Device shared with the capture, offered to hardware MFTs (ADR-026).
    gpu_device: Option<ID3D11Device>,
    choice: EncoderChoice,
    /// Active GPU conversion; `Some` only when the MFT accepted the D3D manager.
    gpu: Option<GpuConverter>,
    /// GPU conversion for the software MFT: NV12 is read back to system memory.
    gpu_readback: Option<Nv12Readback>,
    /// NV12 textures submitted whose packet has not come out yet.
    gpu_inflight: usize,
    backend_name: String,
    is_hardware: bool,
    codec_config: Option<Vec<u8>>,
    /// True when the GOP could not be configured via ICodecAPI and keyframes
    /// are forced manually every `gop_frames` frames.
    manual_gop: bool,
    frame_index: u64,
    /// Input slots granted by `METransformNeedInput` and not yet used.
    input_credits: u32,
    /// True while frames were submitted since the last drain.
    pending_input: bool,
    _mf: MfRuntime,
}

// SAFETY: the COM objects (the MFT, its event generator and ICodecAPI) are only
// used through `&mut self`/`&self` of this struct, so access is serialized and
// never concurrent. They are created in the MTA and may be moved between
// threads under that discipline.
unsafe impl Send for MfVideoEncoder {}

impl MfVideoEncoder {
    /// Creates and starts the encoder, preferring hardware (see
    /// [`MfVideoEncoder::with_preference`]).
    ///
    /// # Errors
    /// Odd/zero dimensions and zero fps are reported as `Encoding`; if no
    /// encoder MFT can be started at all, as `Unsupported`.
    pub fn new(settings: EncoderSettings) -> Result<Self, OtomachiError> {
        Self::with_preference(settings, true)
    }

    /// Creates and starts the encoder.
    ///
    /// With `prefer_hardware`, hardware MFTs are tried first; any failure
    /// during their initialization is logged and the software MFT is used
    /// (H.264 only: HEVC and AV1 always require a hardware MFT).
    ///
    /// # Errors
    /// Same as [`MfVideoEncoder::new`].
    pub fn with_preference(
        settings: EncoderSettings,
        prefer_hardware: bool,
    ) -> Result<Self, OtomachiError> {
        Self::with_gpu_device(settings, prefer_hardware, None)
    }

    /// Like [`Self::with_preference`], offering `device` (the capture's D3D11
    /// device, created with video support and multithread protection) to a
    /// hardware MFT. If the MFT or the GPU cannot use it, the encoder works as
    /// without it; check [`Self::gpu_active`].
    ///
    /// # Errors
    /// Same as [`MfVideoEncoder::new`].
    pub fn with_gpu_device(
        settings: EncoderSettings,
        prefer_hardware: bool,
        device: Option<ID3D11Device>,
    ) -> Result<Self, OtomachiError> {
        Self::with_choice(settings, prefer_hardware, device, EncoderChoice::Auto)
    }

    /// Like [`Self::with_gpu_device`] with an explicit encoder choice. A choice
    /// that cannot be honoured is an error (the caller decides the fallback).
    ///
    /// # Errors
    /// Same as [`MfVideoEncoder::new`], plus `Unsupported` when the chosen MFT
    /// is missing.
    pub fn with_choice(
        settings: EncoderSettings,
        prefer_hardware: bool,
        device: Option<ID3D11Device>,
        choice: EncoderChoice,
    ) -> Result<Self, OtomachiError> {
        if settings.width == 0
            || settings.height == 0
            || settings.width % 2 != 0
            || settings.height % 2 != 0
        {
            return Err(OtomachiError::Encoding(format!(
                "dimensions must be non-zero and even, got {}x{}",
                settings.width, settings.height
            )));
        }
        if settings.fps == 0 {
            return Err(OtomachiError::Encoding("fps must be > 0".into()));
        }

        let mf = MfRuntime::start()?;
        // From here on, Drop performs cleanup if construction fails.
        let mut enc = Self {
            settings,
            transform: None,
            events: None,
            codec_api: None,
            gpu_device: device,
            choice,
            gpu: None,
            gpu_readback: None,
            gpu_inflight: 0,
            backend_name: String::from("unknown"),
            is_hardware: false,
            codec_config: None,
            manual_gop: false,
            frame_index: 0,
            input_credits: 0,
            pending_input: false,
            _mf: mf,
        };
        enc.init_transform(prefer_hardware)?;
        Ok(enc)
    }

    /// Friendly name of the MFT in use (e.g. "NVIDIA H.264 Encoder MFT").
    #[must_use]
    pub fn backend_name(&self) -> &str {
        &self.backend_name
    }

    /// True when the encoder runs on a hardware MFT.
    #[must_use]
    pub const fn is_hardware(&self) -> bool {
        self.is_hardware
    }

    /// True when frames are converted on the GPU (zero-copy for a hardware
    /// MFT, NV12 readback for a software MFT): feed them with
    /// [`Self::encode_gpu`] instead of [`Self::encode_scaled_sync`].
    #[must_use]
    pub const fn gpu_active(&self) -> bool {
        self.gpu.is_some() || self.gpu_readback.is_some()
    }

    /// Settings in use.
    #[must_use]
    pub const fn settings(&self) -> EncoderSettings {
        self.settings
    }

    /// Requests that the next encoded frame be an IDR keyframe.
    pub fn request_keyframe(&mut self) {
        if let Some(api) = &self.codec_api {
            // SAFETY: valid GUID/VARIANT; failure is non-fatal.
            let _ = unsafe { api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &variant_u32(1u32)) };
        }
    }

    fn transform(&self) -> Result<&IMFTransform, OtomachiError> {
        self.transform
            .as_ref()
            .ok_or_else(|| OtomachiError::Encoding("encoder not initialized".into()))
    }

    /// Activation objects of the MFTs matching `flags` (NV12 → `codec`).
    fn enumerate(
        codec: Codec,
        flags: MFT_ENUM_FLAG,
        luid: Option<u64>,
    ) -> Result<Vec<IMFActivate>, OtomachiError> {
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: mf_subtype(codec),
        };
        let mut array: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        if let Some(luid) = luid {
            let mut attrs: Option<IMFAttributes> = None;
            // SAFETY: valid out-pointer.
            unsafe { MFCreateAttributes(&mut attrs, 1) }
                .map_err(|e| enc_err("MFCreateAttributes", &e))?;
            let attrs = attrs.ok_or_else(|| {
                OtomachiError::Encoding("MFCreateAttributes returned null".into())
            })?;
            // SAFETY: plain attribute set on a fresh store.
            unsafe { attrs.SetUINT64(&MFT_ENUM_ADAPTER_LUID, luid) }
                .map_err(|e| enc_err("SetUINT64(adapter LUID)", &e))?;
            // SAFETY: out-pointers are valid for the call; the type-info
            // pointers and `attrs` outlive it.
            unsafe {
                MFTEnum2(
                    MFT_CATEGORY_VIDEO_ENCODER,
                    flags,
                    Some(&raw const input),
                    Some(&raw const output),
                    &attrs,
                    &mut array,
                    &mut count,
                )
            }
            .map_err(|e| enc_err("MFTEnum2", &e))?;
        } else {
            // SAFETY: out-pointers are valid for the duration of the call; the
            // type-info pointers outlive it.
            unsafe {
                MFTEnumEx(
                    MFT_CATEGORY_VIDEO_ENCODER,
                    flags,
                    Some(&raw const input),
                    Some(&raw const output),
                    &mut array,
                    &mut count,
                )
            }
            .map_err(|e| enc_err("MFTEnumEx", &e))?;
        }

        let mut activates = Vec::with_capacity(count as usize);
        if !array.is_null() {
            for i in 0..count as usize {
                // SAFETY: MFTEnumEx returned `count` valid entries; we move
                // each interface out exactly once (ownership of the refcount
                // transfers to the Vec) and then free only the raw array.
                if let Some(a) = unsafe { std::ptr::read(array.add(i)) } {
                    activates.push(a);
                }
            }
            // SAFETY: `array` was allocated with CoTaskMemAlloc by MFTEnumEx
            // and its elements were moved out above.
            unsafe { CoTaskMemFree(Some(array.cast_const().cast())) };
        }
        Ok(activates)
    }

    /// Picks an MFT: hardware first when preferred, then the software MFT.
    fn init_transform(&mut self, prefer_hardware: bool) -> Result<(), OtomachiError> {
        let codec = self.settings.codec;
        let label = codec_label(codec);
        // Only H.264 has a software encoder: other codecs must use hardware.
        let forced = match self.choice {
            EncoderChoice::Hardware { luid } => Some(luid),
            _ => None,
        };
        if self.choice == EncoderChoice::Software && codec != Codec::H264 {
            return Err(OtomachiError::Unsupported(format!(
                "there is no software {label} encoder"
            )));
        }
        if self.choice != EncoderChoice::Software && (prefer_hardware || codec != Codec::H264) {
            match Self::enumerate(codec, hardware_enum_flags(), forced) {
                Ok(acts) => {
                    let acts = match (&self.gpu_device, forced) {
                        (Some(d), None) => prefer_adapter(acts, d),
                        // Drivers ignore the enumeration LUID: keep only this GPU's MFTs.
                        (_, Some(luid)) => {
                            let ads: Vec<Ad> =
                                video_adapters().iter().map(GpuAdapter::ad).collect();
                            let want = canon_luid(&ads, luid);
                            acts.into_iter()
                                .filter(|a| mft_adapters(mft_key(a), &ads).contains(&want))
                                .collect()
                        }
                        _ => acts,
                    };
                    for act in &acts {
                        match self.try_activate(act, true) {
                            Ok(()) => return Ok(()),
                            Err(e) => tracing::warn!(
                                error = %e,
                                mft = %allocated_string(act, &MFT_FRIENDLY_NAME_Attribute)
                                    .unwrap_or_default(),
                                codec = label,
                                "hardware MFT unavailable; trying the next one"
                            ),
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, codec = label, "hardware MFT enumeration failed");
                }
            }
            if forced.is_some() {
                return Err(OtomachiError::Unsupported(format!(
                    "the selected hardware {label} encoder is not available"
                )));
            }
            if codec != Codec::H264 {
                return Err(OtomachiError::Unsupported(format!(
                    "no usable hardware {label} encoder MFT found (there is no software {label} encoder)"
                )));
            }
            tracing::warn!("no usable hardware H.264 encoder; falling back to software");
        }

        let acts = Self::enumerate(codec, software_enum_flags(), None)?;
        let mut last_err = None;
        for act in acts
            .iter()
            .filter(|a| allocated_string(a, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute).is_none())
        {
            match self.try_activate(act, false) {
                Ok(()) => return Ok(()),
                Err(e) => last_err = Some(e),
            }
        }
        Err(OtomachiError::Unsupported(format!(
            "no usable H.264 encoder MFT available{}",
            last_err.map(|e| format!(" ({e})")).unwrap_or_default()
        )))
    }

    /// Activates one candidate and starts it. On failure the candidate is
    /// shut down and the encoder is left without a transform.
    fn try_activate(&mut self, act: &IMFActivate, hardware: bool) -> Result<(), OtomachiError> {
        // SAFETY: activating a transform from a valid IMFActivate.
        let t: IMFTransform = unsafe { act.ActivateObject::<IMFTransform>() }
            .map_err(|e| enc_err("ActivateObject", &e))?;
        let events = Self::async_events(&t, hardware)?;
        self.backend_name = allocated_string(act, &MFT_FRIENDLY_NAME_Attribute)
            .unwrap_or_else(|| format!("unnamed {} MFT", codec_label(self.settings.codec)));
        self.is_hardware = hardware;
        self.transform = Some(t);
        self.events = events;
        if hardware {
            self.enable_gpu();
        } else {
            self.enable_gpu_readback();
        }

        if let Err(e) = self.start_stream() {
            self.gpu = None;
            self.gpu_readback = None;
            self.shutdown_transform();
            self.codec_config = None;
            self.manual_gop = false;
            self.backend_name = String::from("unknown");
            self.is_hardware = false;
            return Err(e);
        }
        Ok(())
    }

    /// Hands the shared device to the MFT (before any media type, as MF
    /// requires). Any failure is logged once and leaves the CPU path in place.
    fn enable_gpu(&mut self) {
        let (Some(device), Some(t)) = (self.gpu_device.as_ref(), self.transform.as_ref()) else {
            return;
        };
        let (w, h) = (self.settings.width, self.settings.height);
        let result = GpuConverter::new(device, w, h, POOL_SIZE).and_then(|conv| {
            if fault::d3d_manager() {
                return Err(OtomachiError::Encoding("injected: SET_D3D_MANAGER".into()));
            }
            // SAFETY: the manager pointer is valid while `conv` lives, and the
            // MFT adds its own reference.
            unsafe { t.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, conv.manager_param()) }
                .map_err(|e| enc_err("SET_D3D_MANAGER", &e))?;
            Ok(conv)
        });
        match result {
            Ok(conv) => self.gpu = Some(conv),
            Err(e) => tracing::warn!(
                error = %e, mft = %self.backend_name,
                "GPU frame path unavailable; converting on the CPU"
            ),
        }
    }

    /// With a software MFT (explicit plan or `auto` fallback), converts on the GPU
    /// when the capture device is available and reads back only NV12 (1.5 B/px
    /// instead of the 4 B/px BGRA copy). A failure leaves the CPU path in place.
    fn enable_gpu_readback(&mut self) {
        let Some(device) = self.gpu_device.as_ref() else {
            return;
        };
        let (w, h) = (self.settings.width, self.settings.height);
        match Nv12Readback::new(device, w, h) {
            Ok(reader) => self.gpu_readback = Some(reader),
            Err(e) => tracing::warn!(
                error = %e, mft = %self.backend_name,
                "GPU NV12 readback unavailable; converting on the CPU"
            ),
        }
    }

    /// Unlocks an asynchronous MFT (hardware only) and returns its event
    /// generator if the MFT is asynchronous.
    fn async_events(
        t: &IMFTransform,
        hardware: bool,
    ) -> Result<Option<IMFMediaEventGenerator>, OtomachiError> {
        // SAFETY: attribute store of a valid transform; a missing store means
        // a synchronous MFT.
        let Ok(attrs) = (unsafe { t.GetAttributes() }) else {
            return Ok(None);
        };
        if hardware {
            // SAFETY: documented unlock attribute, set before media types.
            unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) }
                .map_err(|e| enc_err("MF_TRANSFORM_ASYNC_UNLOCK", &e))?;
        }
        // SAFETY: read-only attribute query.
        let is_async = unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.is_ok_and(|v| v != 0);
        if !is_async {
            return Ok(None);
        }
        // SAFETY: asynchronous MFTs implement IMFMediaEventGenerator.
        let events = t
            .cast::<IMFMediaEventGenerator>()
            .map_err(|e| enc_err("IMFMediaEventGenerator", &e))?;
        Ok(Some(events))
    }

    /// Configures the activated transform and starts streaming.
    fn start_stream(&mut self) -> Result<(), OtomachiError> {
        self.configure_codec_api();
        self.set_types()?;
        let t = self.transform()?;
        // SAFETY: simple message sends on a configured MFT.
        unsafe {
            t.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(|e| enc_err("BEGIN_STREAMING", &e))?;
            t.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(|e| enc_err("START_OF_STREAM", &e))?;
        }
        self.refresh_codec_config();
        tracing::info!(
            backend = %self.backend_name,
            hardware = self.is_hardware,
            asynchronous = self.events.is_some(),
            gpu_frames = self.gpu.is_some(),
            settings = ?self.settings,
            codec = codec_label(self.settings.codec),
            "MF video encoder ready"
        );
        Ok(())
    }

    /// Releases the transform (best-effort end-of-stream messages first).
    fn shutdown_transform(&mut self) {
        self.gpu_inflight = 0;
        self.events = None;
        self.codec_api = None;
        self.input_credits = 0;
        self.pending_input = false;
        if let Some(t) = self.transform.take() {
            // SAFETY: best-effort shutdown messages on a valid MFT.
            unsafe {
                let _ = t.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                let _ = t.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            }
        }
    }

    /// Best-effort ICodecAPI tuning: GOP size, no B-frames, low latency.
    fn configure_codec_api(&mut self) {
        let Some(t) = self.transform.as_ref() else {
            return;
        };
        let Ok(api) = t.cast::<ICodecAPI>() else {
            self.manual_gop = true;
            return;
        };
        // SAFETY: valid GUID/VARIANT pointers for the duration of each call.
        let gop_ok = unsafe {
            api.SetValue(
                &CODECAPI_AVEncMPVGOPSize,
                &variant_u32(self.settings.gop_frames.max(1)),
            )
        }
        .is_ok();
        // SAFETY: as above. Failures are tolerated (optional tuning).
        unsafe {
            let _ = api.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &variant_u32(0u32));
            let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &variant_bool(true));
        }
        if self.is_hardware {
            // Without these some MFTs (AMD) overshoot MF_MT_AVG_BITRATE by 2x.
            let kbps = self.settings.bitrate_kbps;
            let rejected: Vec<&str> = cbr_params(kbps)
                .into_iter()
                .filter(|(_, guid, v)| {
                    // SAFETY: valid GUID/VARIANT pointers for the call.
                    unsafe { api.SetValue(guid, &variant_u32(*v)) }.is_err()
                })
                .map(|(name, _, _)| name)
                .collect();
            tracing::info!(mft = %self.backend_name, kbps, ?rejected, "rate control: CBR via ICodecAPI");
        }
        if !gop_ok {
            tracing::warn!("GOP size not settable; forcing keyframes manually");
        }
        self.manual_gop = !gop_ok;
        self.codec_api = Some(api);
    }

    fn make_type(
        &self,
        subtype: &GUID,
        with_bitrate: bool,
        profile: bool,
    ) -> Result<IMFMediaType, OtomachiError> {
        let s = &self.settings;
        // SAFETY: attribute setters on a freshly created media type.
        unsafe {
            let ty = MFCreateMediaType().map_err(|e| enc_err("MFCreateMediaType", &e))?;
            let r = (|| -> windows::core::Result<()> {
                ty.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                ty.SetGUID(&MF_MT_SUBTYPE, subtype)?;
                if with_bitrate {
                    ty.SetUINT32(&MF_MT_AVG_BITRATE, s.bitrate_kbps.saturating_mul(1000))?;
                }
                ty.SetUINT64(
                    &MF_MT_FRAME_SIZE,
                    (u64::from(s.width) << 32) | u64::from(s.height),
                )?;
                ty.SetUINT64(&MF_MT_FRAME_RATE, (u64::from(s.fps) << 32) | 1)?;
                ty.SetUINT32(&MF_MT_INTERLACE_MODE, INTERLACE_PROGRESSIVE)?;
                ty.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
                if profile {
                    let main = match s.codec {
                        Codec::H264 => H264_PROFILE_MAIN,
                        Codec::Hevc | Codec::Av1 => MAIN_420_8_PROFILE,
                    };
                    ty.SetUINT32(&MF_MT_MPEG2_PROFILE, main)?;
                }
                Ok(())
            })();
            r.map_err(|e| enc_err("configuring media type", &e))?;
            Ok(ty)
        }
    }

    fn set_types(&self) -> Result<(), OtomachiError> {
        let t = self.transform()?;
        // Output type first (the MS encoder requires it), Main profile if accepted.
        let subtype = mf_subtype(self.settings.codec);
        let out = self.make_type(&subtype, true, true)?;
        // SAFETY: valid media type, stream 0 exists on video encoder MFTs.
        if unsafe { t.SetOutputType(0, &out, 0) }.is_err() {
            let out = self.make_type(&subtype, true, false)?;
            // SAFETY: as above.
            unsafe { t.SetOutputType(0, &out, 0) }.map_err(|e| enc_err("SetOutputType", &e))?;
        }
        let inp = self.make_type(&MFVideoFormat_NV12, false, false)?;
        // SAFETY: as above.
        unsafe { t.SetInputType(0, &inp, 0) }.map_err(|e| enc_err("SetInputType", &e))?;
        Ok(())
    }

    fn refresh_codec_config(&mut self) {
        let Some(t) = self.transform.as_ref() else {
            return;
        };
        // SAFETY: querying the current output type and reading a blob into an
        // owned, correctly sized buffer.
        let cfg = unsafe {
            t.GetOutputCurrentType(0).ok().and_then(|ty: IMFMediaType| {
                let size = ty.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).ok()? as usize;
                let mut buf = vec![0u8; size];
                ty.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut buf, None)
                    .ok()?;
                Some(buf)
            })
        };
        if let Some(c) = cfg.filter(|c| !c.is_empty()) {
            self.codec_config = Some(c);
        }
    }

    fn build_input_sample(
        nv12: &[u8],
        pts_ns: i64,
        duration: Duration,
    ) -> Result<IMFSample, OtomachiError> {
        let buf = nv12_memory_buffer(nv12)?;
        Self::timed_sample(&buf, pts_ns, duration)
    }

    fn timed_sample(
        buf: &IMFMediaBuffer,
        pts_ns: i64,
        duration: Duration,
    ) -> Result<IMFSample, OtomachiError> {
        // SAFETY: sample creation and time stamping on valid objects.
        unsafe {
            let sample = MFCreateSample().map_err(|e| enc_err("MFCreateSample", &e))?;
            sample
                .AddBuffer(buf)
                .map_err(|e| enc_err("AddBuffer", &e))?;
            sample
                .SetSampleTime(pts_ns / NS_PER_HNS)
                .map_err(|e| enc_err("SetSampleTime", &e))?;
            let dur_hns =
                i64::try_from(duration.as_nanos() / NS_PER_HNS as u128).unwrap_or(i64::MAX);
            sample
                .SetSampleDuration(dur_hns)
                .map_err(|e| enc_err("SetSampleDuration", &e))?;
            Ok(sample)
        }
    }

    fn sample_to_packet(&mut self, sample: &IMFSample) -> Result<EncodedPacket, OtomachiError> {
        // SAFETY: the contiguous buffer is locked for reading `cur` bytes,
        // copied into an owned Vec and unlocked.
        let mut data = unsafe {
            let buf: IMFMediaBuffer = sample
                .ConvertToContiguousBuffer()
                .map_err(|e| enc_err("ConvertToContiguousBuffer", &e))?;
            let mut ptr = std::ptr::null_mut::<u8>();
            let mut cur = 0u32;
            buf.Lock(&mut ptr, None, Some(&mut cur))
                .map_err(|e| enc_err("output Lock", &e))?;
            let data = std::slice::from_raw_parts(ptr, cur as usize).to_vec();
            buf.Unlock().map_err(|e| enc_err("output Unlock", &e))?;
            data
        };
        if self.settings.codec == Codec::Av1 {
            data.drain(..ivf_prefix_len(&data));
        }
        // SAFETY: simple attribute/property getters on a valid sample.
        let (time, dur, clean) = unsafe {
            (
                sample.GetSampleTime().unwrap_or(0),
                sample.GetSampleDuration().ok(),
                sample
                    .GetUINT32(&MFSampleExtension_CleanPoint)
                    .map(|v| v != 0)
                    .unwrap_or(false),
            )
        };
        let duration = dur.map_or_else(
            || Duration::from_nanos(1_000_000_000 / u64::from(self.settings.fps)),
            |d| Duration::from_nanos(u64::try_from(d.max(0)).unwrap_or(0) * NS_PER_HNS as u64),
        );
        self.gpu_inflight = self.gpu_inflight.saturating_sub(1);
        let is_keyframe = clean || bitstream_is_keyframe(self.settings.codec, &data);
        if is_keyframe && self.codec_config.is_none() {
            self.codec_config = inband_codec_config(self.settings.codec, &data);
        }
        Ok(EncodedPacket {
            pts_ns: time.saturating_mul(NS_PER_HNS),
            duration,
            data,
            is_keyframe,
        })
    }

    /// Performs one `ProcessOutput` call on stream 0.
    fn process_output(&mut self) -> Result<OutputStep, OtomachiError> {
        let t = self.transform()?.clone();
        // SAFETY: stream info query on a configured MFT.
        let info =
            unsafe { t.GetOutputStreamInfo(0) }.map_err(|e| enc_err("GetOutputStreamInfo", &e))?;
        let provides = info.dwFlags & MFT_PROVIDES_SAMPLES_MASK != 0;

        let own_sample = if provides {
            None
        } else {
            // SAFETY: allocating an output sample + buffer of the size the MFT asked for.
            Some(unsafe {
                let buf = MFCreateMemoryBuffer(info.cbSize.max(1))
                    .map_err(|e| enc_err("MFCreateMemoryBuffer(out)", &e))?;
                let s = MFCreateSample().map_err(|e| enc_err("MFCreateSample(out)", &e))?;
                s.AddBuffer(&buf)
                    .map_err(|e| enc_err("AddBuffer(out)", &e))?;
                s
            })
        };

        let mut out = MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(own_sample),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        };
        let mut status = 0u32;
        // SAFETY: `out` is a single valid MFT_OUTPUT_DATA_BUFFER; `status` is a valid out pointer.
        let res = unsafe { t.ProcessOutput(0, std::slice::from_mut(&mut out), &mut status) };

        // SAFETY: after the call, ownership of pSample/pEvents (ours or
        // MFT-provided) is ours; taking them exactly once releases them
        // when the locals drop.
        let (sample, _events) = unsafe {
            (
                ManuallyDrop::take(&mut out.pSample),
                ManuallyDrop::take(&mut out.pEvents),
            )
        };

        match res {
            Ok(()) => match sample {
                Some(s) => Ok(OutputStep::Packet(self.sample_to_packet(&s)?)),
                None => Ok(OutputStep::Continue),
            },
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(OutputStep::Idle),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                // SAFETY: renegotiate with the first type the MFT offers.
                unsafe {
                    let ty = t
                        .GetOutputAvailableType(0, 0)
                        .map_err(|e| enc_err("GetOutputAvailableType", &e))?;
                    t.SetOutputType(0, &ty, 0)
                        .map_err(|e| enc_err("SetOutputType(change)", &e))?;
                }
                self.refresh_codec_config();
                Ok(OutputStep::Continue)
            }
            Err(e) => Err(enc_err("ProcessOutput", &e)),
        }
    }

    /// Calls ProcessOutput until the MFT needs more input, appending packets.
    fn collect_outputs(&mut self, packets: &mut Vec<EncodedPacket>) -> Result<(), OtomachiError> {
        loop {
            match self.process_output()? {
                OutputStep::Packet(p) => packets.push(p),
                OutputStep::Continue => {}
                OutputStep::Idle => return Ok(()),
            }
        }
    }

    /// Polls one event without blocking. Returns the event type if one was
    /// handled, or `None` if no event was pending.
    fn poll_event(
        &mut self,
        packets: &mut Vec<EncodedPacket>,
    ) -> Result<Option<u32>, OtomachiError> {
        let event = match self.events.as_ref() {
            // SAFETY: non-blocking poll on a live event generator.
            Some(generator) => unsafe { generator.GetEvent(MF_EVENT_FLAG_NO_WAIT) },
            None => return Ok(None),
        };
        let event = match event {
            Ok(ev) => ev,
            Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(None),
            Err(e) => return Err(enc_err("GetEvent", &e)),
        };
        // SAFETY: querying the type of a live event object.
        let kind = unsafe { event.GetType() }.map_err(|e| enc_err("IMFMediaEvent::GetType", &e))?;
        match kind {
            EVT_NEED_INPUT => self.input_credits += 1,
            EVT_HAVE_OUTPUT => {
                // Asynchronous MFTs: exactly one ProcessOutput per
                // METransformHaveOutput; any other call returns E_UNEXPECTED.
                if let OutputStep::Packet(p) = self.process_output()? {
                    packets.push(p);
                }
            }
            _ => {}
        }
        Ok(Some(kind))
    }

    /// Handles one event, or sleeps briefly if none is pending. Fails after
    /// `deadline`.
    fn wait_for_event(
        &mut self,
        packets: &mut Vec<EncodedPacket>,
        deadline: Instant,
    ) -> Result<(), OtomachiError> {
        if self.poll_event(packets)?.is_none() {
            if Instant::now() >= deadline {
                return Err(OtomachiError::Encoding(
                    "timed out waiting for the asynchronous encoder".into(),
                ));
            }
            std::thread::sleep(ASYNC_POLL_SLEEP);
        }
        Ok(())
    }

    /// Asynchronous encode: waits for an input slot (METransformNeedInput),
    /// submits the sample and collects whatever outputs are already available.
    fn encode_async(&mut self, sample: &IMFSample) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let mut packets = Vec::new();
        let deadline = Instant::now() + ASYNC_TIMEOUT;
        while self.input_credits == 0 {
            self.wait_for_event(&mut packets, deadline)?;
        }
        let t = self.transform()?.clone();
        loop {
            // SAFETY: valid sample for input stream 0; an input slot was granted.
            match unsafe { t.ProcessInput(0, sample, 0) } {
                Ok(()) => break,
                Err(e) if e.code() == MF_E_NOTACCEPTING => {
                    self.wait_for_event(&mut packets, deadline)?;
                }
                Err(e) => return Err(enc_err("ProcessInput", &e)),
            }
        }
        self.input_credits -= 1;
        self.pending_input = true;
        while self.poll_event(&mut packets)?.is_some() {}
        Ok(packets)
    }

    /// Synchronous encode (the async trait method delegates here).
    ///
    /// # Errors
    /// Fails if the frame size does not match the configuration or MF fails.
    pub fn encode_sync(
        &mut self,
        frame: &CapturedFrame,
    ) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let (w, h) = (self.settings.width as usize, self.settings.height as usize);
        self.encode_scaled_sync(frame, w, h)
    }

    /// Like [`Self::encode_sync`] for a frame of `src_w`x`src_h` BGRA that is
    /// scaled to the configured size during the NV12 conversion (ADR-023).
    ///
    /// # Errors
    /// Fails if the data length does not match `src_w`x`src_h` or MF fails.
    pub fn encode_scaled_sync(
        &mut self,
        frame: &CapturedFrame,
        src_w: usize,
        src_h: usize,
    ) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let (w, h) = (self.settings.width as usize, self.settings.height as usize);
        if frame.data.len() != src_w * src_h * 4 || src_w == 0 || src_h == 0 {
            return Err(OtomachiError::Encoding(format!(
                "frame size mismatch: expected {}x{} BGRA ({} bytes), got {} bytes",
                src_w,
                src_h,
                src_w * src_h * 4,
                frame.data.len()
            )));
        }
        let nv12 = bgra_scale_to_nv12(&frame.data, src_w, src_h, w, h);
        let duration = if frame.meta.duration.is_zero() {
            Duration::from_nanos(1_000_000_000 / u64::from(self.settings.fps))
        } else {
            frame.meta.duration
        };
        let sample = Self::build_input_sample(&nv12, frame.meta.pts, duration)?;
        self.submit(&sample)
    }

    /// Encodes one BGRA texture of the shared device (the even crop
    /// `crop_w`x`crop_h` at its top-left), converted to NV12 and scaled to the
    /// configured size on the GPU. A hardware MFT receives the NV12 texture
    /// without leaving VRAM; a software MFT receives NV12 read back to system
    /// memory (`nv12_memory_buffer`).
    ///
    /// # Errors
    /// `Unsupported` when [`Self::gpu_active`] is false; otherwise any GPU or MF
    /// failure. The caller should then fall back to the CPU path.
    pub fn encode_gpu(
        &mut self,
        src: &ID3D11Texture2D,
        crop_w: u32,
        crop_h: u32,
        pts_ns: i64,
        duration: Duration,
    ) -> Result<Vec<EncodedPacket>, OtomachiError> {
        if fault::encode_gpu() {
            return Err(OtomachiError::Encoding("injected: encode_gpu".into()));
        }
        let duration = if duration.is_zero() {
            Duration::from_nanos(1_000_000_000 / u64::from(self.settings.fps))
        } else {
            duration
        };
        let mut packets = Vec::new();
        let surface = self.gpu.is_some();
        if surface {
            // A ring texture may still be read by the MFT until its packet is out.
            let deadline = Instant::now() + ASYNC_TIMEOUT;
            while self.gpu_inflight + 1 >= POOL_SIZE {
                self.wait_for_event(&mut packets, deadline)?;
            }
        }
        let sample = if surface {
            let gpu = self
                .gpu
                .as_mut()
                .ok_or_else(|| OtomachiError::Unsupported("GPU path not active".into()))?;
            let texture = gpu.convert(src, crop_w, crop_h)?;
            let buf = gpu::surface_buffer(&texture)?;
            Self::timed_sample(&buf, pts_ns, duration)?
        } else if let Some(reader) = self.gpu_readback.as_mut() {
            match reader.convert(src, crop_w, crop_h, pts_ns, duration)? {
                Some(frame) => Self::build_input_sample(&frame.nv12, frame.pts_ns, frame.duration)?,
                // The first frame is queued in the ring; it reaches the MFT on
                // the next call or at drain.
                None => return Ok(packets),
            }
        } else {
            return Err(OtomachiError::Unsupported("GPU path not active".into()));
        };
        if surface {
            self.gpu_inflight += 1;
        }
        packets.extend(self.submit(&sample)?);
        Ok(packets)
    }

    /// Feeds one input sample (forcing a keyframe on the manual GOP boundary)
    /// and returns the packets that are ready.
    fn submit(&mut self, sample: &IMFSample) -> Result<Vec<EncodedPacket>, OtomachiError> {
        if self.manual_gop && self.frame_index % u64::from(self.settings.gop_frames.max(1)) == 0 {
            if let Some(api) = &self.codec_api {
                // SAFETY: valid GUID/VARIANT; failure is non-fatal.
                let _ =
                    unsafe { api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &variant_u32(1u32)) };
            }
        }
        self.frame_index += 1;

        if self.events.is_some() {
            return self.encode_async(sample);
        }

        let t = self.transform()?;
        // SAFETY: valid sample for input stream 0.
        unsafe { t.ProcessInput(0, sample, 0) }.map_err(|e| enc_err("ProcessInput", &e))?;
        let mut packets = Vec::new();
        self.collect_outputs(&mut packets)?;
        Ok(packets)
    }

    /// Submits the NV12 frame still pending in the software readback ring,
    /// with the timestamps of the frame it came from. Hardware paths have no
    /// pending frame and return no packets.
    ///
    /// # Errors
    /// GPU readback or Media Foundation failure.
    pub fn flush_gpu_readback(&mut self) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let Some(reader) = self.gpu_readback.as_mut() else {
            return Ok(Vec::new());
        };
        let Some(frame) = reader.finish()? else {
            return Ok(Vec::new());
        };
        let sample = Self::build_input_sample(&frame.nv12, frame.pts_ns, frame.duration)?;
        self.submit(&sample)
    }

    /// Drops a pending software readback frame without submitting it (the
    /// timeline restarts after a pause, and its pts belong to the old one).
    pub fn discard_gpu_readback(&mut self) {
        if let Some(reader) = self.gpu_readback.as_mut() {
            reader.discard_pending();
        }
    }

    /// Drains the encoder and returns all remaining packets. A pending NV12
    /// frame from the software readback ring is submitted before the drain.
    ///
    /// # Errors
    /// Fails if Media Foundation reports an error or an asynchronous encoder
    /// does not finish draining in time.
    pub fn drain_sync(&mut self) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let mut packets = self.flush_gpu_readback()?;
        if self.events.is_some() {
            packets.extend(self.drain_async()?);
            return Ok(packets);
        }
        let t = self.transform()?;
        // SAFETY: message send on a streaming MFT.
        unsafe { t.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) }
            .map_err(|e| enc_err("COMMAND_DRAIN", &e))?;
        self.collect_outputs(&mut packets)?;
        Ok(packets)
    }

    /// Asynchronous drain: waits for `METransformDrainComplete`, then re-arms
    /// the stream so later frames are accepted.
    fn drain_async(&mut self) -> Result<Vec<EncodedPacket>, OtomachiError> {
        let mut packets = Vec::new();
        if !self.pending_input {
            // Nothing was submitted since the last drain.
            return Ok(packets);
        }
        let t = self.transform()?.clone();
        // SAFETY: message send on a streaming MFT.
        unsafe { t.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) }
            .map_err(|e| enc_err("COMMAND_DRAIN", &e))?;
        let deadline = Instant::now() + ASYNC_TIMEOUT;
        loop {
            match self.poll_event(&mut packets)? {
                Some(EVT_DRAIN_COMPLETE) => break,
                Some(_) => {}
                None => {
                    if Instant::now() >= deadline {
                        return Err(OtomachiError::Encoding(
                            "timed out draining the asynchronous encoder".into(),
                        ));
                    }
                    std::thread::sleep(ASYNC_POLL_SLEEP);
                }
            }
        }
        // Every output arrived with its METransformHaveOutput event above.
        self.pending_input = false;
        self.input_credits = 0;
        self.gpu_inflight = 0;
        // SAFETY: re-arms the stream so the encoder accepts input after a drain.
        unsafe { t.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0) }
            .map_err(|e| enc_err("START_OF_STREAM (after drain)", &e))?;
        Ok(packets)
    }
}

#[async_trait]
impl VideoEncoder for MfVideoEncoder {
    async fn encode(&mut self, frame: CapturedFrame) -> Result<Vec<EncodedPacket>, OtomachiError> {
        self.encode_sync(&frame)
    }

    async fn drain(&mut self) -> Result<Vec<EncodedPacket>, OtomachiError> {
        self.drain_sync()
    }

    fn codec_config(&self) -> Option<&[u8]> {
        self.codec_config.as_deref()
    }
}

impl Drop for MfVideoEncoder {
    fn drop(&mut self) {
        self.shutdown_transform();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::await_holding_lock)] // guard is only for cross-test exclusion
    use super::hw_lock;
    #[test]
    fn cbr_params_use_bits_per_second_and_one_second_buffer() {
        let p = super::cbr_params(16000);
        assert_eq!(
            p.map(|(_, _, v)| v),
            [0, 16_000_000, 16_000_000, 16_000_000]
        );
    }

    use super::*;
    use otomachi_common::capture::FrameMeta;

    fn px(w: usize, h: usize, b: u8, g: u8, r: u8) -> Vec<u8> {
        std::iter::repeat_n([b, g, r, 255], w * h)
            .flatten()
            .collect()
    }

    #[test]
    fn hybrid_laptop_pairs_each_mft_once() {
        let (a, n) = (0xA_u64, 0xB_u64);
        let ads: [Ad; 2] = [(a, 0x1002, 1), (n, 0x10DE, 2)];
        // AMD h264 twice (once with LUID), NVENC h264 twice (vendor only / LUID).
        let mfts: Vec<MftKey> = vec![
            (None, Some(0x1002)),
            (Some(a), Some(0x1002)),
            (None, Some(0x10DE)),
            (Some(n), Some(0x10DE)),
            (None, Some(0x1002)),
        ];
        let got = pair_mfts(&mfts, &ads);
        let luids: Vec<_> = got.iter().map(|(i, l)| (mfts[i[0]].1, *l)).collect();
        assert_eq!(luids, [(Some(0x1002), Some(a)), (Some(0x10DE), Some(n))]);
        // Every MFT of a GPU stays behind its single entry.
        assert_eq!(got[0].0, [0, 1, 4]);
        assert_eq!(got[1].0, [2, 3]);
        assert_eq!(
            pair_mfts(&[(None, Some(0x1002))], &ads),
            [(vec![0], Some(a))]
        );
        assert_eq!(
            pair_mfts(&[(None, Some(0x10DE))], &[(n, 0x10DE, 2)]),
            [(vec![0], Some(n))]
        );
        assert_eq!(pair_mfts(&[(None, Some(0x8086))], &ads), [(vec![0], None)]);
        // Never cross vendors.
        assert!(mft_adapters((None, Some(0x1002)), &ads) == [a]);
    }

    /// Ryzen 8845HS + RTX 3050 laptop: two AMD MFTs per codec with different
    /// CLSIDs (same key) must list once; so must the Radeon exposed as two LUIDs.
    #[test]
    fn duplicate_amd_entries_collapse() {
        let (a1, a2, n) = (0xA_u64, 0xC_u64, 0xB_u64);
        // Two AMD MFTs (vendor only) + one NVENC MFT, per codec.
        let mfts: Vec<MftKey> = vec![
            (None, Some(0x1002)),
            (None, Some(0x1002)),
            (None, Some(0x10DE)),
        ];
        // One Radeon, one RTX.
        let one = [(a1, 0x1002, 7), (n, 0x10DE, 9)];
        let got = pair_mfts(&mfts, &one);
        assert_eq!(got, [(vec![0, 1], Some(a1)), (vec![2], Some(n))]);
        // One Radeon exposed as two LUIDs with the same DeviceId/SubSysId.
        let two = [(a1, 0x1002, 7), (a2, 0x1002, 7), (n, 0x10DE, 9)];
        assert_eq!(pair_mfts(&mfts, &two), got);
        // MFTs reporting either LUID land in the same group.
        let by_luid: Vec<MftKey> = vec![(Some(a1), Some(0x1002)), (Some(a2), Some(0x1002))];
        assert_eq!(pair_mfts(&by_luid, &two), [(vec![0, 1], Some(a1))]);
        // A LUID DXGI does not know falls back to the vendor's GPU.
        assert_eq!(
            pair_mfts(&[(Some(0xFF), Some(0x10DE))], &two),
            [(vec![0], Some(n))]
        );
        // Truly different GPUs (other DeviceId) stay apart.
        let diff = [(a1, 0x1002, 7), (a2, 0x1002, 8)];
        assert_eq!(pair_mfts(&mfts[..1], &diff).len(), 2);
        // Old stored ids resolve through the alias list.
        assert_eq!(gpu_luids(&two, a2), [a1, a2]);
        let info = EncoderInfo {
            name: "x".into(),
            hardware: true,
            vendor: Vendor::Amf,
            adapter_luid: Some(a1),
            adapter_name: None,
            aliases: vec![a1, a2],
        };
        assert!(info.matches(Codec::H264, &info.id(Codec::H264).unwrap()));
        assert!(info.matches(Codec::H264, "amd:h264:000000000000000c"));
        assert!(!info.matches(Codec::H264, "amd:hevc:000000000000000c"));
        assert!(!info.matches(Codec::H264, "nvenc:h264:000000000000000c"));
    }

    #[test]
    fn adapter_ordering() {
        let (l, v) = (7u64, 0x1002u32);
        // LUID match first, others keep order.
        let m = [
            (Some(1), Some(0x10DE)),
            (Some(2), Some(0x10DE)),
            (Some(7), Some(0x1002)),
        ];
        assert_eq!(order_by_adapter(&m, l, v), [2, 0, 1]);
        // LUID wins over a matching vendor on a different adapter.
        let m = [(Some(1), Some(0x1002)), (Some(7), Some(0x1002))];
        assert_eq!(order_by_adapter(&m, l, v), [1, 0]);
        // No LUID: vendor fallback.
        let m = [(None, Some(0x10DE)), (None, Some(0x1002))];
        assert_eq!(order_by_adapter(&m, l, v), [1, 0]);
        // No match: unchanged. Single GPU: unchanged.
        let m = [(Some(1), Some(0x10DE)), (None, None)];
        assert_eq!(order_by_adapter(&m, l, v), [0, 1]);
        assert_eq!(order_by_adapter(&[(Some(7), Some(0x1002))], l, v), [0]);
        assert_eq!(vendor_id_from_str("VEN_10DE"), Some(0x10DE));
        assert_eq!(vendor_id_from_str("junk"), None);
    }

    fn near(a: u8, b: u8) -> bool {
        a.abs_diff(b) <= 2
    }

    #[test]
    fn nv12_size_and_colors() {
        let (w, h) = (16, 8);
        for ((b, g, r), (ey, eu, ev)) in [
            ((255, 255, 255), (235, 128, 128)),
            ((0, 0, 0), (16, 128, 128)),
            ((0, 0, 255), (63, 102, 240)),
        ] {
            let out = bgra_to_nv12(&px(w, h, b, g, r), w, h);
            assert_eq!(out.len(), w * h * 3 / 2);
            assert!(near(out[0], ey), "Y {} vs {ey}", out[0]);
            assert!(near(out[w * h], eu), "U {} vs {eu}", out[w * h]);
            assert!(near(out[w * h + 1], ev), "V {} vs {ev}", out[w * h + 1]);
        }
    }

    /// The original per-pixel implementation, kept as the reference for
    /// `nv12_matches_reference`.
    fn reference_bgra_to_nv12(bgra: &[u8], w: usize, h: usize) -> Vec<u8> {
        let mut out = vec![0u8; w * h * 3 / 2];
        let (y_plane, uv_plane) = out.split_at_mut(w * h);
        let luma = |r: i32, g: i32, b: i32| -> u8 {
            let v = (11_966 * r + 40_254 * g + 4_064 * b + 32_768) >> 16;
            (v + 16).clamp(0, 255) as u8
        };
        let cb = |r: i32, g: i32, b: i32| -> u8 {
            let v = (-6_593 * r - 22_190 * g + 28_784 * b + 32_768) >> 16;
            (v + 128).clamp(0, 255) as u8
        };
        let cr = |r: i32, g: i32, b: i32| -> u8 {
            let v = (28_784 * r - 26_142 * g - 2_641 * b + 32_768) >> 16;
            (v + 128).clamp(0, 255) as u8
        };
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                y_plane[y * w + x] = luma(
                    i32::from(bgra[i + 2]),
                    i32::from(bgra[i + 1]),
                    i32::from(bgra[i]),
                );
            }
        }
        for cy in 0..h / 2 {
            for cx in 0..w / 2 {
                let (mut r, mut g, mut b) = (0i32, 0i32, 0i32);
                for (dy, dx) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                    let i = ((cy * 2 + dy) * w + cx * 2 + dx) * 4;
                    b += i32::from(bgra[i]);
                    g += i32::from(bgra[i + 1]);
                    r += i32::from(bgra[i + 2]);
                }
                let (r, g, b) = ((r + 2) / 4, (g + 2) / 4, (b + 2) / 4);
                let o = cy * w + cx * 2;
                uv_plane[o] = cb(r, g, b);
                uv_plane[o + 1] = cr(r, g, b);
            }
        }
        out
    }

    #[test]
    fn nv12_matches_reference() {
        for (w, h, seed) in [
            (2, 2, 1),
            (16, 8, 2),
            (34, 18, 3),
            (642, 30, 4),
            (1920, 1080, 5),
        ] {
            let src = noise_bgra(w, h, seed);
            assert_eq!(
                bgra_to_nv12(&src, w, h),
                reference_bgra_to_nv12(&src, w, h),
                "mismatch at {w}x{h}"
            );
        }
    }

    #[test]
    fn nv12_empty_frame_is_empty() {
        assert!(bgra_to_nv12(&[], 0, 0).is_empty());
    }

    /// Deterministic pseudo-random BGRA image (opaque alpha) for benchmarks.
    fn noise_bgra(w: usize, h: usize, mut seed: u32) -> Vec<u8> {
        (0..w * h * 4)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                if i % 4 == 3 { 255 } else { (seed >> 24) as u8 }
            })
            .collect()
    }

    /// Mean time of `bgra_to_nv12` at 1920x1080.
    /// Run: `cargo test --release -p otomachi-encoder-win -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark: run in --release with --nocapture"]
    fn bench_bgra_to_nv12_1080p() {
        let (w, h) = (1920usize, 1080usize);
        let src = noise_bgra(w, h, 0x9E37_79B9);
        for _ in 0..5 {
            std::hint::black_box(bgra_to_nv12(std::hint::black_box(&src), w, h));
        }
        let iterations = 60u32;
        let start = std::time::Instant::now();
        for _ in 0..iterations {
            std::hint::black_box(bgra_to_nv12(std::hint::black_box(&src), w, h));
        }
        let per_frame = start.elapsed() / iterations;
        eprintln!(
            "bgra_to_nv12 {w}x{h}: {:.3} ms/frame ({iterations} iterations)",
            per_frame.as_secs_f64() * 1000.0
        );
    }

    #[test]
    fn scale_same_size_is_plain_conversion() {
        let src = noise_bgra(34, 18, 7);
        assert_eq!(
            bgra_scale_to_nv12(&src, 34, 18, 34, 18),
            bgra_to_nv12(&src, 34, 18)
        );
    }

    #[test]
    fn scale_output_size_and_flat_color_are_preserved() {
        for (sw, sh, dw, dh) in [(64, 36, 32, 18), (50, 30, 34, 20), (1920, 1080, 1280, 720)] {
            let out = bgra_scale_to_nv12(&px(sw, sh, 40, 120, 200), sw, sh, dw, dh);
            assert_eq!(out.len(), dw * dh * 3 / 2);
            let flat = bgra_to_nv12(&px(2, 2, 40, 120, 200), 2, 2);
            assert!(out[..dw * dh].iter().all(|&y| y == flat[0]), "{sw}x{sh}");
            assert!(
                out[dw * dh..].chunks(2).all(|c| c == &flat[4..6]),
                "{sw}x{sh}"
            );
        }
    }

    #[test]
    fn scale_horizontal_ramp_matches_hand_computed_bilinear() {
        // Gray ramp 0, 64, 128, 192 over 4 columns -> 2 columns sample at 0.5 and 2.5.
        let mut src = Vec::new();
        for _ in 0..4 {
            for v in [0u8, 64, 128, 192] {
                src.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let expected = {
            let mut e = Vec::new();
            for _ in 0..2 {
                for v in [32u8, 160] {
                    e.extend_from_slice(&[v, v, v, 255]);
                }
            }
            bgra_to_nv12(&e, 2, 2)
        };
        assert_eq!(bgra_scale_to_nv12(&src, 4, 4, 2, 2), expected);
    }

    #[test]
    fn scale_up_is_monotonic_and_stays_in_range() {
        // 2x1-ish ramp stretched: values never leave the source range.
        let mut src = Vec::new();
        for _ in 0..2 {
            for v in [0u8, 255] {
                src.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let out = bgra_scale_to_nv12(&src, 2, 2, 8, 4);
        let row = &out[..8];
        assert!(row.windows(2).all(|p| p[0] <= p[1]), "{row:?}");
        assert!(row.iter().all(|&y| (16..=235).contains(&y)));
    }

    /// Per-frame time of the scale+convert path.
    /// Run: `cargo test --release -p otomachi-encoder-win -- --ignored --nocapture bench_scale`.
    #[test]
    #[ignore = "benchmark: run in --release with --nocapture"]
    fn bench_scale_to_nv12() {
        for (sw, sh, dw, dh) in [(2560, 1440, 1920, 1080), (1920, 1080, 1280, 720)] {
            let src = noise_bgra(sw, sh, 0x9E37_79B9);
            for _ in 0..5 {
                std::hint::black_box(bgra_scale_to_nv12(
                    std::hint::black_box(&src),
                    sw,
                    sh,
                    dw,
                    dh,
                ));
            }
            let iterations = 60u32;
            let start = std::time::Instant::now();
            for _ in 0..iterations {
                std::hint::black_box(bgra_scale_to_nv12(
                    std::hint::black_box(&src),
                    sw,
                    sh,
                    dw,
                    dh,
                ));
            }
            eprintln!(
                "bgra_scale_to_nv12 {sw}x{sh} -> {dw}x{dh}: {:.3} ms/frame ({iterations} iterations)",
                (start.elapsed() / iterations).as_secs_f64() * 1000.0
            );
        }
    }

    #[test]
    fn contains_nal_detects_types() {
        assert!(contains_nal(&[0, 0, 0, 1, 0x67, 1, 2], 7));
        assert!(contains_nal(&[0, 0, 1, 0x65], 5));
        assert!(!contains_nal(&[0, 0, 0, 1, 0x41, 9], 7));
    }

    fn settings(width: u32, height: u32) -> EncoderSettings {
        EncoderSettings {
            width,
            height,
            fps: 30,
            bitrate_kbps: 8000,
            gop_frames: 30,
            codec: Codec::H264,
        }
    }

    fn synthetic(w: usize, h: usize, i: usize) -> Vec<u8> {
        let mut d = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let o = (y * w + x) * 4;
                d[o] = ((x + i * 7) & 0xff) as u8;
                d[o + 1] = ((y * 2 + i * 3) & 0xff) as u8;
                d[o + 2] = ((x + y + i * 11) & 0xff) as u8;
                d[o + 3] = 255;
            }
        }
        d
    }

    fn frame(w: usize, h: usize, i: usize) -> CapturedFrame {
        CapturedFrame {
            meta: FrameMeta::new(
                std::time::Instant::now(),
                i as i64 * 33_333_333,
                Duration::from_nanos(33_333_333),
                false,
            ),
            data: synthetic(w, h, i),
        }
    }

    #[test]
    fn ivf_framing_is_measured_only_when_the_size_matches() {
        let unit = [0x12, 0x00, 0x32, 0x01, 0xAA];
        let mut frame = vec![5, 0, 0, 0, 33, 0, 0, 0, 0, 0, 0, 0];
        frame.extend_from_slice(&unit);
        assert_eq!(ivf_prefix_len(&frame), 12);
        // File header: magic, version 0, header length 32.
        let mut first = b"DKIF".to_vec();
        first.extend_from_slice(&[0, 0, 32, 0]);
        first.resize(32, 0);
        first.extend_from_slice(&frame);
        assert_eq!(ivf_prefix_len(&first), 44);
        // A bare temporal unit, a truncated frame and a lone magic stay intact.
        assert_eq!(ivf_prefix_len(&unit), 0);
        assert_eq!(ivf_prefix_len(&frame[..frame.len() - 1]), 0);
        assert_eq!(ivf_prefix_len(b"DKIF"), 0);
    }

    /// Checks the ADR-008 output contract of a complete encoded stream.
    fn assert_valid_stream(packets: &[EncodedPacket], codec_config: Option<&[u8]>) {
        assert!(!packets.is_empty(), "no packets produced");
        assert!(packets[0].is_keyframe, "first packet must be a keyframe");
        for p in packets {
            assert!(
                p.data.starts_with(&[0, 0, 0, 1]) || p.data.starts_with(&[0, 0, 1]),
                "packet must start with an Annex-B start code"
            );
        }
        let has_sps = packets.iter().any(|p| contains_nal(&p.data, 7))
            || codec_config.is_some_and(|c| contains_nal(c, 7));
        assert!(has_sps, "SPS NAL not found");
        assert!(
            packets.windows(2).all(|w| w[0].pts_ns <= w[1].pts_ns),
            "PTS not monotonic"
        );
    }

    #[test]
    fn maps_vendor_ids() {
        assert_eq!(vendor_from_id("VEN_10DE&DEV_2504"), Vendor::Nvenc);
        assert_eq!(vendor_from_id("ven_1002"), Vendor::Amf);
        assert_eq!(vendor_from_id("VEN_8086"), Vendor::Intel);
        assert_eq!(vendor_from_id("VEN_1234"), Vendor::Software);
        assert_eq!(vendor_from_id(""), Vendor::Software);
    }

    #[test]
    fn rejects_odd_dimensions() {
        let r = MfVideoEncoder::new(EncoderSettings {
            width: 641,
            height: 360,
            fps: 30,
            bitrate_kbps: 2000,
            gop_frames: 30,
            codec: Codec::H264,
        });
        assert!(matches!(r, Err(OtomachiError::Encoding(_))));
    }

    #[test]
    fn lists_video_encoders_per_codec() {
        let _hw = hw_lock();
        for codec in [Codec::H264, Codec::Hevc, Codec::Av1] {
            let list = list_video_encoders(codec).expect("enumeration must not fail");
            if list.is_empty() {
                eprintln!("encoders {codec:?}: none");
            }
            for e in &list {
                eprintln!("encoders {codec:?}: {e:?}");
            }
            assert!(
                list.iter().all(|e| !e.name.is_empty()),
                "encoder without a name"
            );
            if codec == Codec::H264 {
                assert!(!list.is_empty(), "no H.264 encoder MFT found");
            }
        }
    }

    /// Encodes 60 frames of 720p with `codec` on hardware. Returns `None`
    /// (after printing why) when this PC has no hardware encoder for it.
    fn encode_hardware(codec: Codec) -> Option<(Vec<EncodedPacket>, MfVideoEncoder)> {
        let has_hw = list_video_encoders(codec)
            .map(|l| l.iter().any(|e| e.hardware))
            .unwrap_or(false);
        if !has_hw {
            eprintln!("SKIP: no hardware {codec:?} encoder on this PC");
            return None;
        }
        let mut enc = MfVideoEncoder::new(EncoderSettings {
            codec,
            ..settings(1280, 720)
        })
        .unwrap_or_else(|e| panic!("hardware {codec:?} listed but encoder failed: {e}"));
        assert!(enc.is_hardware());
        eprintln!("{codec:?} backend: {}", enc.backend_name());
        let mut packets = Vec::new();
        for i in 0..60 {
            packets.extend(enc.encode_sync(&frame(1280, 720, i)).unwrap());
        }
        packets.extend(enc.drain_sync().unwrap());
        Some((packets, enc))
    }

    #[test]
    fn encodes_60_frames_720p_hevc_hardware() {
        let _hw = hw_lock();
        let Some((packets, enc)) = encode_hardware(Codec::Hevc) else {
            return;
        };
        assert!(!packets.is_empty(), "no packets produced");
        assert!(packets[0].is_keyframe, "first packet must be a keyframe");
        let cfg = enc.codec_config().expect("HEVC codec config");
        eprintln!(
            "HEVC packets={} keyframes={} codec_config={}B: {cfg:02x?}",
            packets.len(),
            packets.iter().filter(|p| p.is_keyframe).count(),
            cfg.len()
        );
        let types: Vec<u8> = annexb_nals(cfg).iter().map(|n| hevc_nal_type(n)).collect();
        for want in [32, 33, 34] {
            assert!(types.contains(&want), "NAL {want} missing in {types:?}");
        }
        assert!(
            packets.windows(2).all(|w| w[0].pts_ns <= w[1].pts_ns),
            "PTS not monotonic"
        );
        assert_eq!(packets.len(), 60, "every input frame must yield one packet");
    }

    #[test]
    fn encodes_60_frames_720p_av1_hardware() {
        let _hw = hw_lock();
        let Some((packets, enc)) = encode_hardware(Codec::Av1) else {
            return;
        };
        assert!(packets[0].is_keyframe, "first packet must be a keyframe");
        let cfg = enc.codec_config().expect("AV1 sequence header");
        assert!(
            av1_obus(cfg).iter().any(|(kind, _)| *kind == 1),
            "no sequence header OBU in codec config"
        );
    }

    #[test]
    fn hevc_av1_without_hardware_are_unsupported_not_software() {
        let _hw = hw_lock();
        // With a hardware MFT this builds; without one it must be Unsupported.
        for codec in [Codec::Hevc, Codec::Av1] {
            let has_hw = list_video_encoders(codec).is_ok_and(|l| l.iter().any(|e| e.hardware));
            let r = MfVideoEncoder::with_preference(
                EncoderSettings {
                    codec,
                    ..settings(640, 360)
                },
                false,
            );
            match (has_hw, r) {
                (false, Err(OtomachiError::Unsupported(m))) => assert!(m.contains("hardware")),
                (false, other) => panic!("expected Unsupported, got {:?}", other.map(|_| ())),
                (true, r) => assert!(r.is_ok_and(|e| e.is_hardware())),
            }
        }
    }

    #[test]
    fn keyframe_and_config_detection_per_codec() {
        // HEVC: IDR_W_RADL (19) is `0x26 0x01`, TRAIL_R (1) is `0x02 0x01`.
        let idr = [0, 0, 0, 1, 0x26, 0x01, 0xAF];
        let trail = [0, 0, 0, 1, 0x02, 0x01, 0xAF];
        assert!(bitstream_is_keyframe(Codec::Hevc, &idr));
        assert!(!bitstream_is_keyframe(Codec::Hevc, &trail));
        let au = [
            0, 0, 0, 1, 0x40, 0x01, 1, 0, 0, 0, 1, 0x42, 0x01, 2, 0, 0, 0, 1, 0x44, 0x01, 3, 0, 0,
            0, 1, 0x26, 0x01, 9,
        ];
        let cfg = inband_codec_config(Codec::Hevc, &au).unwrap();
        assert_eq!(
            cfg,
            [
                0, 0, 0, 1, 0x40, 0x01, 1, 0, 0, 0, 1, 0x42, 0x01, 2, 0, 0, 0, 1, 0x44, 0x01, 3
            ]
        );
        // AV1: temporal delimiter + sequence header (type 1) + frame (type 6).
        let tu = [0x12, 0x00, 0x0A, 0x02, 0xAA, 0xBB, 0x32, 0x01, 0xCC];
        assert!(bitstream_is_keyframe(Codec::Av1, &tu));
        assert_eq!(
            inband_codec_config(Codec::Av1, &tu).unwrap(),
            [0x0A, 0x02, 0xAA, 0xBB]
        );
        assert!(!bitstream_is_keyframe(
            Codec::Av1,
            &[0x12, 0x00, 0x32, 0x01, 0xCC]
        ));
    }

    #[tokio::test]
    async fn encodes_real_h264_software() {
        let _hw = hw_lock();
        let mut enc = match MfVideoEncoder::with_preference(settings(640, 360), false) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("SKIP: no H.264 MFT available: {e}");
                return;
            }
        };
        assert!(
            !enc.is_hardware(),
            "software preference must not use hardware"
        );
        eprintln!("backend: {}", enc.backend_name());

        let mut packets = Vec::new();
        for i in 0..60 {
            packets.extend(enc.encode(frame(640, 360, i)).await.unwrap());
        }
        packets.extend(enc.drain().await.unwrap());
        assert_valid_stream(&packets, enc.codec_config());

        // A second drain must not fail.
        enc.drain().await.unwrap();
    }

    #[tokio::test]
    async fn encodes_60_frames_720p_hardware_preferred() {
        let _hw = hw_lock();
        let listed_hw = list_video_encoders(Codec::H264)
            .map(|l| l.iter().any(|e| e.hardware))
            .unwrap_or(false);
        let mut enc = match MfVideoEncoder::with_preference(settings(1280, 720), true) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("SKIP: no H.264 MFT available: {e}");
                return;
            }
        };
        eprintln!(
            "backend: {} (hardware={}, hardware listed={listed_hw})",
            enc.backend_name(),
            enc.is_hardware()
        );
        if listed_hw {
            assert!(
                enc.is_hardware(),
                "a hardware MFT is listed but was not used"
            );
        }

        let mut packets = Vec::new();
        for i in 0..60 {
            packets.extend(enc.encode(frame(1280, 720, i)).await.unwrap());
        }
        packets.extend(enc.drain().await.unwrap());
        assert_valid_stream(&packets, enc.codec_config());
        eprintln!(
            "packets={} keyframes={} codec_config={:?}B",
            packets.len(),
            packets.iter().filter(|p| p.is_keyframe).count(),
            enc.codec_config().map(<[u8]>::len)
        );
        assert_eq!(packets.len(), 60, "every input frame must yield one packet");
    }

    #[tokio::test]
    async fn rejects_mismatched_frame() {
        let _hw = hw_lock();
        let Ok(mut enc) = MfVideoEncoder::with_preference(settings(640, 360), false) else {
            eprintln!("SKIP: no H.264 MFT available");
            return;
        };
        let err = enc.encode(frame(320, 240, 0)).await.unwrap_err();
        assert!(matches!(err, OtomachiError::Encoding(m) if m.contains("mismatch")));
    }

    /// Benchmark: `cargo test --release -p otomachi-encoder-win -- --ignored bench --nocapture`.
    #[tokio::test]
    #[ignore = "benchmark; run with --release --ignored"]
    async fn bench_software_vs_hardware_1080p_120_frames() {
        let _hw = hw_lock();
        for (label, prefer_hw) in [("software", false), ("hardware", true)] {
            let mut enc = match MfVideoEncoder::with_preference(settings(1920, 1080), prefer_hw) {
                Ok(e) => e,
                Err(e) => {
                    eprintln!("{label}: SKIP ({e})");
                    continue;
                }
            };
            let mut encode_time = Duration::ZERO;
            let mut packets = 0usize;
            for i in 0..120 {
                // Frame synthesis is excluded from the timing.
                let f = frame(1920, 1080, i);
                let t0 = Instant::now();
                packets += enc.encode(f).await.unwrap().len();
                encode_time += t0.elapsed();
            }
            let t0 = Instant::now();
            packets += enc.drain().await.unwrap().len();
            encode_time += t0.elapsed();
            let fps = 120.0 / encode_time.as_secs_f64();
            eprintln!(
                "BENCH {label}: backend='{}' hardware={} frames=120 packets={packets} time={:.3}s fps={fps:.1}",
                enc.backend_name(),
                enc.is_hardware(),
                encode_time.as_secs_f64()
            );
        }
    }
}
