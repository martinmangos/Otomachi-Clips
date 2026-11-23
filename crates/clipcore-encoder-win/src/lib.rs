//! Windows encoder backends.
//!
//! Currently: [`MfH264Encoder`], an H.264 encoder on top of Media Foundation
//! implementing the `VideoEncoder` contract of ADR-008 (PTS in nanoseconds,
//! Annex-B output, `codec_config()` = SPS/PPS).
//!
//! Backend selection: a **synchronous** MFT (normally Microsoft's software
//! "H264 Encoder MFT") is used for simplicity and robustness.
//!
//! Next step (not implemented): hardware encoders (NVENC/AMF/QuickSync MFTs)
//! are *asynchronous* MFTs. Supporting them requires enumerating with
//! `MFT_ENUM_FLAG_HARDWARE`, setting `MF_TRANSFORM_ASYNC_UNLOCK`, and driving
//! the MFT from `IMFMediaEventGenerator` events (`METransformNeedInput` /
//! `METransformHaveOutput`) instead of the ProcessInput/ProcessOutput loop.
//!
//! Colour conversion: BGRA → NV12 on the CPU using BT.709, limited (studio)
//! range. See [`bgra_to_nv12`].
#![cfg(windows)]
// Media Foundation / COM is only reachable through FFI; every `unsafe` block
// below carries a `// SAFETY:` justification.
#![allow(unsafe_code)]

use std::mem::ManuallyDrop;
use std::time::Duration;

use async_trait::async_trait;
use clipcore_capture::CapturedFrame;
use clipcore_common::ClipCoreError;
use clipcore_encoder::{EncodedPacket, VideoEncoder};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Foundation::VARIANT_BOOL;
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode, ICodecAPI, IMFActivate,
    IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_MPEG2_PROFILE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_VERSION, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFMediaType_Video, MFSTARTUP_FULL, MFSampleExtension_CleanPoint, MFShutdown,
    MFStartup, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_END_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFT_REGISTER_TYPE_INFO, MFTEnumEx,
    MFVideoFormat_H264, MFVideoFormat_NV12,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Variant::{
    VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL, VT_UI4,
};
use windows::core::Interface;

/// `MFT_OUTPUT_STREAM_PROVIDES_SAMPLES` | `MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES`.
const MFT_PROVIDES_SAMPLES_MASK: u32 = 0x100 | 0x200;
/// `MFVideoInterlace_Progressive`.
const INTERLACE_PROGRESSIVE: u32 = 2;
/// `eAVEncH264VProfile_Main`.
const H264_PROFILE_MAIN: u32 = 77;
/// MF time unit: 100 ns.
const NS_PER_HNS: i64 = 100;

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

fn enc_err(ctx: &str, e: &windows::core::Error) -> ClipCoreError {
    ClipCoreError::Encoding(format!("{ctx}: {e}"))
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

/// H.264 encoder backed by a synchronous Media Foundation transform.
pub struct MfH264Encoder {
    settings: EncoderSettings,
    // Declared before nothing else matters: released explicitly in `Drop`
    // before `MFShutdown`.
    transform: Option<IMFTransform>,
    codec_api: Option<ICodecAPI>,
    backend_name: String,
    codec_config: Option<Vec<u8>>,
    /// True when the GOP could not be configured via ICodecAPI and keyframes
    /// are forced manually every `gop_frames` frames.
    manual_gop: bool,
    frame_index: u64,
    com_initialized: bool,
}

// SAFETY: the COM objects (an MTA-created MFT and its ICodecAPI) are only ever
// used through `&mut self`/`&self` of this struct, so access is serialized and
// never concurrent. Synchronous MFTs created in the MTA are free-threaded
// enough to be moved between threads under that discipline.
unsafe impl Send for MfH264Encoder {}

impl MfH264Encoder {
    /// Creates and starts the encoder.
    ///
    /// # Errors
    /// `ClipCoreError::Config`-like problems are reported as `Encoding`
    /// (odd/zero dimensions); a missing MFT as `Unsupported`.
    pub fn new(settings: EncoderSettings) -> Result<Self, ClipCoreError> {
        if settings.width == 0
            || settings.height == 0
            || settings.width % 2 != 0
            || settings.height % 2 != 0
        {
            return Err(ClipCoreError::Encoding(format!(
                "dimensions must be non-zero and even, got {}x{}",
                settings.width, settings.height
            )));
        }
        if settings.fps == 0 {
            return Err(ClipCoreError::Encoding("fps must be > 0".into()));
        }

        // SAFETY: plain COM init; HRESULT is inspected below.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let com_initialized = if hr.is_ok() {
            true // S_OK or S_FALSE: balanced by CoUninitialize.
        } else if hr == RPC_E_CHANGED_MODE {
            false // Thread already in STA; MF still works, do not uninitialize.
        } else {
            return Err(ClipCoreError::Encoding(format!("CoInitializeEx: {hr:?}")));
        };

        // SAFETY: MFStartup is refcounted; balanced by MFShutdown in Drop (or below on error).
        if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) } {
            if com_initialized {
                // SAFETY: balances the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
            return Err(enc_err("MFStartup", &e));
        }

        // From here on, Drop performs cleanup if construction fails.
        let mut enc = Self {
            settings,
            transform: None,
            codec_api: None,
            backend_name: String::from("unknown"),
            codec_config: None,
            manual_gop: false,
            frame_index: 0,
            com_initialized,
        };
        enc.init_transform()?;
        Ok(enc)
    }

    /// Friendly name of the MFT in use (e.g. "H264 Encoder MFT").
    #[must_use]
    pub fn backend_name(&self) -> &str {
        &self.backend_name
    }

    /// Settings in use.
    #[must_use]
    pub const fn settings(&self) -> EncoderSettings {
        self.settings
    }

    fn transform(&self) -> Result<&IMFTransform, ClipCoreError> {
        self.transform
            .as_ref()
            .ok_or_else(|| ClipCoreError::Encoding("encoder not initialized".into()))
    }

    fn enumerate_sync_mfts() -> Result<Vec<IMFActivate>, ClipCoreError> {
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        let mut array: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        // SAFETY: out-pointers are valid for the duration of the call; the
        // type-info pointers outlive it.
        unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&raw const input),
                Some(&raw const output),
                &mut array,
                &mut count,
            )
        }
        .map_err(|e| enc_err("MFTEnumEx", &e))?;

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

    fn friendly_name(activate: &IMFActivate) -> Option<String> {
        let mut pwstr = windows::core::PWSTR::null();
        let mut len = 0u32;
        // SAFETY: out-pointers valid; on success the string is CoTaskMem-allocated.
        unsafe { activate.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut pwstr, &mut len) }
            .ok()?;
        // SAFETY: pwstr is a valid NUL-terminated string returned just above.
        let s = unsafe { pwstr.to_string() }.ok();
        // SAFETY: allocated by GetAllocatedString with CoTaskMemAlloc.
        unsafe { CoTaskMemFree(Some(pwstr.0.cast_const().cast())) };
        s
    }

    fn init_transform(&mut self) -> Result<(), ClipCoreError> {
        let activates = Self::enumerate_sync_mfts()?;
        let mut last_err = None;
        for act in &activates {
            // SAFETY: activating a transform from a valid IMFActivate.
            match unsafe { act.ActivateObject::<IMFTransform>() } {
                Ok(t) => {
                    self.backend_name =
                        Self::friendly_name(act).unwrap_or_else(|| "unnamed H.264 MFT".into());
                    self.transform = Some(t);
                    break;
                }
                Err(e) => last_err = Some(e),
            }
        }
        if self.transform.is_none() {
            return Err(ClipCoreError::Unsupported(format!(
                "no synchronous H.264 encoder MFT available{}",
                last_err.map(|e| format!(" ({e})")).unwrap_or_default()
            )));
        }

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
        tracing::info!(backend = %self.backend_name, ?self.settings, "MF H.264 encoder ready");
        Ok(())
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
        if !gop_ok {
            tracing::warn!("GOP size not settable; forcing keyframes manually");
        }
        self.manual_gop = !gop_ok;
        self.codec_api = Some(api);
    }

    fn make_type(
        &self,
        subtype: &windows::core::GUID,
        with_bitrate: bool,
        profile: bool,
    ) -> Result<IMFMediaType, ClipCoreError> {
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
                    ty.SetUINT32(&MF_MT_MPEG2_PROFILE, H264_PROFILE_MAIN)?;
                }
                Ok(())
            })();
            r.map_err(|e| enc_err("configuring media type", &e))?;
            Ok(ty)
        }
    }

    fn set_types(&self) -> Result<(), ClipCoreError> {
        let t = self.transform()?;
        // Output type first (the MS encoder requires it), Main profile if accepted.
        let out = self.make_type(&MFVideoFormat_H264, true, true)?;
        // SAFETY: valid media type, stream 0 exists on video encoder MFTs.
        if unsafe { t.SetOutputType(0, &out, 0) }.is_err() {
            let out = self.make_type(&MFVideoFormat_H264, true, false)?;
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
        &self,
        nv12: &[u8],
        pts_ns: i64,
        duration: Duration,
    ) -> Result<IMFSample, ClipCoreError> {
        let len = u32::try_from(nv12.len())
            .map_err(|_| ClipCoreError::Encoding("frame too large".into()))?;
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

            let sample = MFCreateSample().map_err(|e| enc_err("MFCreateSample", &e))?;
            sample
                .AddBuffer(&buf)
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

    fn sample_to_packet(&self, sample: &IMFSample) -> Result<EncodedPacket, ClipCoreError> {
        // SAFETY: the contiguous buffer is locked for reading `cur` bytes,
        // copied into an owned Vec and unlocked.
        let data = unsafe {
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
        let is_keyframe = clean || contains_nal(&data, 5);
        Ok(EncodedPacket {
            pts_ns: time.saturating_mul(NS_PER_HNS),
            duration,
            data,
            is_keyframe,
        })
    }

    /// Calls ProcessOutput until the MFT needs more input.
    fn collect_outputs(&mut self) -> Result<Vec<EncodedPacket>, ClipCoreError> {
        let mut packets = Vec::new();
        loop {
            let t = self.transform()?.clone();
            // SAFETY: stream info query on a configured MFT.
            let info = unsafe { t.GetOutputStreamInfo(0) }
                .map_err(|e| enc_err("GetOutputStreamInfo", &e))?;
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
                Ok(()) => {
                    if let Some(s) = sample {
                        packets.push(self.sample_to_packet(&s)?);
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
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
                }
                Err(e) => return Err(enc_err("ProcessOutput", &e)),
            }
        }
        Ok(packets)
    }

    /// Synchronous encode (the async trait method delegates here).
    ///
    /// # Errors
    /// Fails if the frame size does not match the configuration or MF fails.
    pub fn encode_sync(
        &mut self,
        frame: &CapturedFrame,
    ) -> Result<Vec<EncodedPacket>, ClipCoreError> {
        let (w, h) = (self.settings.width as usize, self.settings.height as usize);
        if frame.data.len() != w * h * 4 {
            return Err(ClipCoreError::Encoding(format!(
                "frame size mismatch: expected {}x{} BGRA ({} bytes), got {} bytes",
                w,
                h,
                w * h * 4,
                frame.data.len()
            )));
        }
        let nv12 = bgra_to_nv12(&frame.data, w, h);
        let duration = if frame.meta.duration.is_zero() {
            Duration::from_nanos(1_000_000_000 / u64::from(self.settings.fps))
        } else {
            frame.meta.duration
        };
        let sample = self.build_input_sample(&nv12, frame.meta.pts, duration)?;

        if self.manual_gop && self.frame_index % u64::from(self.settings.gop_frames.max(1)) == 0 {
            if let Some(api) = &self.codec_api {
                // SAFETY: valid GUID/VARIANT; failure is non-fatal.
                let _ =
                    unsafe { api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &variant_u32(1u32)) };
            }
        }
        self.frame_index += 1;

        let t = self.transform()?;
        // SAFETY: valid sample for input stream 0.
        unsafe { t.ProcessInput(0, &sample, 0) }.map_err(|e| enc_err("ProcessInput", &e))?;
        self.collect_outputs()
    }

    /// Synchronous drain.
    ///
    /// # Errors
    /// Fails if Media Foundation reports an error.
    pub fn drain_sync(&mut self) -> Result<Vec<EncodedPacket>, ClipCoreError> {
        let t = self.transform()?;
        // SAFETY: message send on a streaming MFT.
        unsafe { t.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) }
            .map_err(|e| enc_err("COMMAND_DRAIN", &e))?;
        self.collect_outputs()
    }
}

#[async_trait]
impl VideoEncoder for MfH264Encoder {
    async fn encode(&mut self, frame: CapturedFrame) -> Result<Vec<EncodedPacket>, ClipCoreError> {
        self.encode_sync(&frame)
    }

    async fn drain(&mut self) -> Result<Vec<EncodedPacket>, ClipCoreError> {
        self.drain_sync()
    }

    fn codec_config(&self) -> Option<&[u8]> {
        self.codec_config.as_deref()
    }
}

impl Drop for MfH264Encoder {
    fn drop(&mut self) {
        if let Some(t) = self.transform.take() {
            // SAFETY: best-effort shutdown messages on a valid MFT.
            unsafe {
                let _ = t.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                let _ = t.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            }
        }
        self.codec_api = None;
        // SAFETY: balances the MFStartup / CoInitializeEx done in `new`
        // (all COM objects have been released above).
        unsafe {
            let _ = MFShutdown();
            if self.com_initialized {
                CoUninitialize();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipcore_common::capture::FrameMeta;

    fn px(w: usize, h: usize, b: u8, g: u8, r: u8) -> Vec<u8> {
        std::iter::repeat_n([b, g, r, 255], w * h)
            .flatten()
            .collect()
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
    /// Run: `cargo test --release -p clipcore-encoder-win -- --ignored --nocapture`.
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
    fn contains_nal_detects_types() {
        assert!(contains_nal(&[0, 0, 0, 1, 0x67, 1, 2], 7));
        assert!(contains_nal(&[0, 0, 1, 0x65], 5));
        assert!(!contains_nal(&[0, 0, 0, 1, 0x41, 9], 7));
    }

    #[test]
    fn rejects_odd_dimensions() {
        let r = MfH264Encoder::new(EncoderSettings {
            width: 641,
            height: 360,
            fps: 30,
            bitrate_kbps: 2000,
            gop_frames: 30,
        });
        assert!(r.is_err());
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

    #[tokio::test]
    async fn encodes_real_h264() {
        let settings = EncoderSettings {
            width: 640,
            height: 360,
            fps: 30,
            bitrate_kbps: 2000,
            gop_frames: 30,
        };
        let mut enc = match MfH264Encoder::new(settings) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("SKIP: no H.264 MFT available: {e}");
                return;
            }
        };
        eprintln!("backend: {}", enc.backend_name());

        let mut packets = Vec::new();
        for i in 0..60 {
            packets.extend(enc.encode(frame(640, 360, i)).await.unwrap());
        }
        packets.extend(enc.drain().await.unwrap());

        assert!(!packets.is_empty(), "no packets produced");
        assert!(packets[0].is_keyframe, "first packet must be a keyframe");
        for p in &packets {
            assert!(
                p.data.starts_with(&[0, 0, 0, 1]) || p.data.starts_with(&[0, 0, 1]),
                "packet must start with an Annex-B start code"
            );
        }
        let has_sps = packets.iter().any(|p| contains_nal(&p.data, 7))
            || enc.codec_config().is_some_and(|c| contains_nal(c, 7));
        assert!(has_sps, "SPS NAL not found");
        assert!(
            packets.windows(2).all(|w| w[0].pts_ns <= w[1].pts_ns),
            "PTS not monotonic"
        );

        let total: usize = packets.iter().map(|p| p.data.len()).sum();
        let keyframes = packets.iter().filter(|p| p.is_keyframe).count();
        eprintln!(
            "packets={} keyframes={} avg_bytes={} codec_config={:?}B",
            packets.len(),
            keyframes,
            total / packets.len(),
            enc.codec_config().map(<[u8]>::len)
        );
        // A second drain must not fail.
        enc.drain().await.unwrap();
    }

    #[tokio::test]
    async fn rejects_mismatched_frame() {
        let settings = EncoderSettings {
            width: 640,
            height: 360,
            fps: 30,
            bitrate_kbps: 2000,
            gop_frames: 30,
        };
        let Ok(mut enc) = MfH264Encoder::new(settings) else {
            eprintln!("SKIP: no H.264 MFT available");
            return;
        };
        let err = enc.encode(frame(320, 240, 0)).await.unwrap_err();
        assert!(matches!(err, ClipCoreError::Encoding(m) if m.contains("mismatch")));
    }
}
