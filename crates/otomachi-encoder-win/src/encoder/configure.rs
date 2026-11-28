//! Codec settings (`ICodecAPI`), media types and the codec configuration.

use otomachi_common::{Codec, OtomachiError};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonBufferSize, CODECAPI_AVEncCommonMaxBitRate,
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonRateControlMode,
    CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize, CODECAPI_AVLowLatencyMode,
    ICodecAPI, IMFMediaType, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_MPEG2_PROFILE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_VIDEO_MAX_MB_PER_SEC, MFMediaType_Video,
    MFVideoFormat_NV12, eAVEncCommonRateControlMode_PeakConstrainedVBR,
};
use windows::core::{GUID, Interface};

use super::session::Session;
use crate::mf::{enc_err, media_type, subtype, variant_bool, variant_u32};

/// `MFVideoInterlace_Progressive`.
const INTERLACE_PROGRESSIVE: u32 = 2;
/// `eAVEncH264VProfile_Main`.
const H264_PROFILE_MAIN: u32 = 77;
/// `eAVEncH265VProfile_Main_420_8` and `eAVEncAV1VProfile_Main_420_8`.
const MAIN_420_8_PROFILE: u32 = 1;

impl Session {
    /// Sets one optional codec property; returns whether the MFT took it.
    fn set_property(api: &ICodecAPI, property: &GUID, value: u32) -> bool {
        // SAFETY: valid GUID and VARIANT for the duration of the call.
        unsafe { api.SetValue(property, &variant_u32(value)) }.is_ok()
    }

    /// GOP, no B-frames, low latency and an explicit rate control. Every
    /// property is optional: what the MFT refuses is logged.
    pub(super) fn configure_codec_api(&mut self) {
        let Ok(api) = self.transform.cast::<ICodecAPI>() else {
            tracing::warn!("MFT without ICodecAPI: default rate control, manual GOP");
            self.manual_gop = true;
            return;
        };
        let s = self.settings;
        let bits_per_second = s.bitrate_kbps.saturating_mul(1000);
        // Peak-constrained VBR (ADR-031 §4): measured on Intel and NVIDIA, it
        // tracks the target at least as closely as CBR on busy frames and
        // writes far less on static ones.
        let rate = [
            (
                "mode",
                CODECAPI_AVEncCommonRateControlMode,
                eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32,
            ),
            ("mean", CODECAPI_AVEncCommonMeanBitRate, bits_per_second),
            (
                "max",
                CODECAPI_AVEncCommonMaxBitRate,
                bits_per_second.saturating_add(bits_per_second / 2),
            ),
            // One second of video, in bytes.
            (
                "buffer",
                CODECAPI_AVEncCommonBufferSize,
                bits_per_second / 8,
            ),
        ];
        let refused: Vec<&str> = rate
            .iter()
            .filter(|(_, property, value)| !Self::set_property(&api, property, *value))
            .map(|(name, ..)| *name)
            .collect();
        if !refused.is_empty() {
            tracing::debug!(?refused, "MFT refused rate control properties");
        }
        self.manual_gop = !Self::set_property(&api, &CODECAPI_AVEncMPVGOPSize, s.gop_frames.max(1));
        if self.manual_gop {
            tracing::debug!("GOP size not settable; forcing keyframes manually");
        }
        let _ = Self::set_property(&api, &CODECAPI_AVEncMPVDefaultBPictureCount, 0);
        // SAFETY: valid GUID and VARIANT for the duration of the call.
        let _ = unsafe { api.SetValue(&CODECAPI_AVLowLatencyMode, &variant_bool(true)) };
        self.codec_api = Some(api);
    }

    fn video_type(
        &self,
        format: &GUID,
        with_bitrate: bool,
        profile: bool,
    ) -> windows::core::Result<IMFMediaType> {
        let s = &self.settings;
        let main = match s.codec {
            Codec::H264 => H264_PROFILE_MAIN,
            Codec::Hevc | Codec::Av1 => MAIN_420_8_PROFILE,
        };
        let mut numbers = vec![(MF_MT_INTERLACE_MODE, INTERLACE_PROGRESSIVE)];
        if with_bitrate {
            numbers.push((MF_MT_AVG_BITRATE, s.bitrate_kbps.saturating_mul(1000)));
        }
        if profile {
            numbers.push((MF_MT_MPEG2_PROFILE, main));
        }
        media_type(
            &[
                (MF_MT_MAJOR_TYPE, MFMediaType_Video),
                (MF_MT_SUBTYPE, *format),
            ],
            &numbers,
            &[
                (
                    MF_MT_FRAME_SIZE,
                    (u64::from(s.width) << 32) | u64::from(s.height),
                ),
                (MF_MT_FRAME_RATE, (u64::from(s.fps) << 32) | 1),
                (MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1),
            ],
        )
    }

    /// Output type first (the Microsoft encoder requires it), with the Main
    /// profile when accepted, then NV12 input.
    pub(super) fn set_types(&self) -> Result<(), OtomachiError> {
        let format = subtype(self.settings.codec);
        let build = |format: &GUID, bitrate, profile| {
            self.video_type(format, bitrate, profile)
                .map_err(|e| enc_err("configuring media type", &e))
        };
        let with_profile = build(&format, true, true)?;
        // SAFETY: valid media type; stream 0 exists on video encoder MFTs.
        if unsafe { self.transform.SetOutputType(0, &with_profile, 0) }.is_err() {
            let plain = build(&format, true, false)?;
            // SAFETY: as above.
            unsafe { self.transform.SetOutputType(0, &plain, 0) }
                .map_err(|e| enc_err("SetOutputType", &e))?;
        }
        let input = build(&MFVideoFormat_NV12, false, false)?;
        // SAFETY: as above.
        unsafe { self.transform.SetInputType(0, &input, 0) }
            .map_err(|e| enc_err("SetInputType", &e))
    }

    /// Macroblocks (16x16) per second the driver declares for this configured
    /// MFT, when it declares them. Only the low 28 bits are the value.
    pub(crate) fn declared_macroblock_rate(&self) -> Option<u32> {
        // SAFETY: attribute store of a configured transform.
        let attributes = unsafe { self.transform.GetAttributes() }.ok()?;
        // SAFETY: read-only attribute query.
        let rate = unsafe { attributes.GetUINT32(&MF_VIDEO_MAX_MB_PER_SEC) }.ok()?;
        Some(rate & 0x0fff_ffff)
    }

    /// Reads the parameter sets the MFT exposes on its output type, if any.
    pub(super) fn refresh_codec_config(&mut self) {
        // SAFETY: query of the current output type.
        let Ok(ty) = (unsafe { self.transform.GetOutputCurrentType(0) }) else {
            return;
        };
        // SAFETY: blob size query on a valid media type.
        let Ok(size) = (unsafe { ty.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) }) else {
            return;
        };
        let mut blob = vec![0u8; size as usize];
        // SAFETY: `blob` has exactly the size just reported.
        if unsafe { ty.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut blob, None) }.is_ok()
            && !blob.is_empty()
        {
            self.codec_config = Some(blob);
        }
    }
}
