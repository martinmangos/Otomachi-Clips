//! Which encoder MFTs Windows offers (ADR-031).
//!
//! "Hardware" means returned by the enumeration with `MFT_ENUM_FLAG_HARDWARE`
//! alone: the enumeration flags add categories up, so mixing in the sync/async
//! ones would also list software MFTs as hardware.

use otomachi_common::{Codec, OtomachiError, Vendor};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, MFCreateAttributes, MFMediaType_Video, MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_ADAPTER_LUID, MFT_ENUM_FLAG, MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_ENUM_HARDWARE_VENDOR_ID_Attribute,
    MFT_FRIENDLY_NAME_Attribute, MFT_REGISTER_TYPE_INFO, MFT_TRANSFORM_CLSID_Attribute, MFTEnum2,
    MFTEnumEx, MFVideoFormat_NV12,
};
use windows::core::GUID;

use crate::adapter::{AdapterLuid, list_adapters};
use crate::mf::{MfRuntime, allocated_string, enc_err, subtype, take_activates};
use crate::settings::codec_label;

/// Which MFTs to enumerate. All of them take NV12.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Query {
    /// Every hardware MFT.
    Hardware,
    /// The hardware MFTs Windows associates with one adapter (`MFTEnum2`).
    HardwareOn(AdapterLuid),
    /// Synchronous MFTs without a hardware vendor (the Microsoft software one).
    Software,
    /// Every MFT of any kind, for listings.
    All,
}

/// An encoder MFT that can be activated.
#[derive(Debug, Clone)]
pub(crate) struct Candidate {
    pub(crate) activate: IMFActivate,
    pub(crate) name: String,
    /// `VEN_xxxx` of hardware MFTs.
    pub(crate) vendor_id: Option<String>,
    pub(crate) clsid: Option<GUID>,
}

impl Candidate {
    fn new(activate: IMFActivate, codec: Codec) -> Self {
        let name = allocated_string(&activate, &MFT_FRIENDLY_NAME_Attribute)
            .unwrap_or_else(|| format!("unnamed {} MFT", codec_label(codec)));
        let vendor_id = allocated_string(&activate, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute);
        // SAFETY: attribute query on a valid activation object.
        let clsid = unsafe { activate.GetGUID(&MFT_TRANSFORM_CLSID_Attribute) }.ok();
        Self {
            activate,
            name,
            vendor_id,
            clsid,
        }
    }

    /// Same MFT as `other` (Windows can register one CLSID more than once).
    pub(crate) fn same_mft(&self, other: &Self) -> bool {
        self.clsid.is_some() && self.clsid == other.clsid
    }
}

fn adapter_attributes(luid: AdapterLuid) -> windows::core::Result<IMFAttributes> {
    let mut attributes = None;
    // SAFETY: valid out-pointer.
    unsafe { MFCreateAttributes(&mut attributes, 1) }?;
    let attributes = attributes.ok_or_else(windows::core::Error::empty)?;
    // SAFETY: the blob is copied into the attribute store.
    unsafe { attributes.SetBlob(&MFT_ENUM_ADAPTER_LUID, &luid.to_bytes()) }?;
    Ok(attributes)
}

fn enumerate(codec: Codec, query: Query) -> windows::core::Result<Vec<IMFActivate>> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype(codec),
    };
    let sort = MFT_ENUM_FLAG_SORTANDFILTER;
    let flags: MFT_ENUM_FLAG = match query {
        Query::Hardware | Query::HardwareOn(_) => MFT_ENUM_FLAG_HARDWARE | sort,
        Query::Software => MFT_ENUM_FLAG_SYNCMFT | sort,
        // The union also returns MFTs neither category lists on its own (the
        // Microsoft DX12 encoders, for one).
        Query::All => {
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | sort
        }
    };
    let mut array: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    if let Query::HardwareOn(luid) = query {
        let attributes = adapter_attributes(luid)?;
        // SAFETY: valid out-pointers; the type infos and attributes outlive the call.
        unsafe {
            MFTEnum2(
                MFT_CATEGORY_VIDEO_ENCODER,
                flags,
                Some(&raw const input),
                Some(&raw const output),
                &attributes,
                &mut array,
                &mut count,
            )
        }?;
    } else {
        // SAFETY: valid out-pointers; the type infos outlive the call.
        unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                flags,
                Some(&raw const input),
                Some(&raw const output),
                &mut array,
                &mut count,
            )
        }?;
    }
    // SAFETY: the array and count come from the successful call above.
    Ok(unsafe { take_activates(array, count) })
}

/// The MFTs matching `query` in Windows' preference order, one per CLSID.
/// Media Foundation must be running.
pub(crate) fn candidates(codec: Codec, query: Query) -> Result<Vec<Candidate>, OtomachiError> {
    let found = enumerate(codec, query).map_err(|e| enc_err("MFT enumeration", &e))?;
    let mut out: Vec<Candidate> = Vec::new();
    for activate in found {
        let candidate = Candidate::new(activate, codec);
        let software_only = matches!(query, Query::Software);
        if software_only && candidate.vendor_id.is_some() {
            continue;
        }
        if !out.iter().any(|c| c.same_mft(&candidate)) {
            out.push(candidate);
        }
    }
    Ok(out)
}

/// An encoder MFT found by [`list_video_encoders`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncoderInfo {
    /// Friendly name, e.g. "NVIDIA H.264 Encoder MFT".
    pub name: String,
    /// True for MFTs of the hardware category.
    pub hardware: bool,
    /// Vendor of the MFT. `otomachi_common::Vendor` has no "unknown" variant, so
    /// hardware MFTs of an unrecognised vendor are reported as
    /// `Vendor::Software`; check `hardware` first.
    pub vendor: Vendor,
}

/// Lists the encoder MFTs of `codec` registered on this machine: hardware ones
/// first, those of the default adapter (where the capture runs) before the
/// rest. Registration is not proof that one works: see [`crate::diagnose`].
/// No encoder or device is opened.
///
/// # Errors
/// Fails if Media Foundation cannot start or cannot enumerate MFTs.
pub fn list_video_encoders(codec: Codec) -> Result<Vec<EncoderInfo>, OtomachiError> {
    let _mf = MfRuntime::start()?;
    let mut hardware = candidates(codec, Query::Hardware)?;
    // DXGI lists the process's default adapter first.
    let capture = list_adapters().ok().and_then(|a| a.into_iter().next());
    if let Some(capture) = capture
        && let Ok(own) = candidates(codec, Query::HardwareOn(capture.luid))
    {
        hardware.sort_by_key(|c| !own.iter().any(|o| o.same_mft(c)));
    }
    let all = candidates(codec, Query::All)?;
    let others = all
        .iter()
        .filter(|c| !hardware.iter().any(|h| h.same_mft(c)));
    Ok(hardware
        .iter()
        .map(|c| EncoderInfo {
            name: c.name.clone(),
            hardware: true,
            vendor: c
                .vendor_id
                .as_deref()
                .map_or(Vendor::Software, vendor_from_id),
        })
        .chain(others.map(|c| EncoderInfo {
            name: c.name.clone(),
            hardware: false,
            vendor: Vendor::Software,
        }))
        .collect())
}

/// Maps a PCI vendor id string (e.g. `VEN_10DE`) to a [`Vendor`].
pub(crate) fn vendor_from_id(id: &str) -> Vendor {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_vendor_ids() {
        assert_eq!(vendor_from_id("VEN_10DE&DEV_2504"), Vendor::Nvenc);
        assert_eq!(vendor_from_id("ven_1002"), Vendor::Amf);
        assert_eq!(vendor_from_id("VEN_8086"), Vendor::Intel);
        assert_eq!(vendor_from_id("VEN_1234"), Vendor::Software);
        assert_eq!(vendor_from_id(""), Vendor::Software);
    }

    #[test]
    fn lists_video_encoders_per_codec() {
        let _serial = crate::serial_media_test();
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
            // Hardware entries come first and a software one is never "hardware".
            let first_other = list.iter().position(|e| !e.hardware).unwrap_or(list.len());
            assert!(list[first_other..].iter().all(|e| !e.hardware));
            if codec == Codec::H264 {
                assert!(!list.is_empty(), "no H.264 encoder MFT found");
            }
        }
    }
}
