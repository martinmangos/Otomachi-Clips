# ADR-021: HEVC and AV1 through Media Foundation

## Context
The encoder path was H.264 only. NVIDIA, AMD and Intel hardware encode HEVC
and (RTX 40+, RX 7000+, Arc) AV1, which give smaller clips at equal quality.

## Decision
- One Media Foundation backend for all vendors: `MfVideoEncoder` (alias
  `MfH264Encoder`) takes `EncoderSettings.codec: clipcore_common::Codec`
  (`h264` default, `hevc`, `av1`; serde lowercase). The same enumeration,
  async-unlock and event-driven code path serves every vendor MFT
  (`list_video_encoders(codec)`). Input stays NV12 from the CPU conversion.
- Not native SDKs (NVENC, AMF, VPL) for now: three SDKs and three code paths
  for the same result; MF already reaches all three vendors' hardware. Revisit
  only if MF limits (rate-control control, latency, zero-copy D3D input) bite.
- Only H.264 has a software fallback (Microsoft MFT). HEVC/AV1 without a
  hardware MFT fail with `ClipCoreError::Unsupported`. Note: this PC also lists
  `HEVCVideoExtensionEncoder` (software, from the HEVC Video Extensions); it is
  deliberately not used.
- Profiles: H.264 Main, HEVC Main (8-bit 4:2:0), AV1 Main (8-bit 4:2:0),
  requested through `MF_MT_MPEG2_PROFILE` (retried without it if rejected).
  GOP/B-frames/low latency use `ICodecAPI` as for H.264, failures tolerated.
- Keyframes: `MFSampleExtension_CleanPoint` first; fallback by bitstream
  (H.264 IDR, HEVC NAL 19-21, AV1 sequence-header OBU).
- Codec config: `MF_MT_MPEG_SEQUENCE_HEADER` of the output type; fallback the
  in-band parameter sets / sequence header of the first keyframe. HEVC =
  VPS+SPS+PPS Annex-B; AV1 = sequence header OBU.
- MP4 (`clipcore-media`): `Mp4Writer::new_with_codec(codec)`; `new` stays
  H.264. HEVC: `hvc1` + `hvcC` (profile/tier/level/compat/constraint flags,
  chroma format and bit depth parsed from the SPS; VPS/SPS/PPS arrays complete;
  4-byte lengths; VPS/SPS/PPS/AUD removed from samples). AV1: `av01` + `av1C`
  (fields parsed from the sequence header OBU; `configOBUs` = that OBU; samples
  = temporal units without temporal delimiters, OBUs with size fields).
- `StreamInfo.codec` carries the codec from the pipeline to the service, which
  passes it to the MP4 writer. The pipeline still hardcodes H.264; selection
  through config/IPC/UI is phase B.

## Consequences
- Verified here (RTX 3060): NVIDIA HEVC hardware encode; `hvc1` MP4 accepted by
  ffprobe (`codec_name=hevc`, 640x360, 60 frames) and decoded by ffmpeg without
  errors; `hvcC` checked against the real NVIDIA VPS/SPS/PPS.
- Not verified: AV1 end to end (Ampere has no AV1 encoder; `av1C` is only
  checked against a hand-written sequence header and the assumed input format),
  AMD and Intel MFTs (HEVC and AV1).
- AV1 assumption: the MFT delivers one temporal unit per sample in the AV1
  low-overhead format (OBUs with `obu_has_size_field = 1`). If a vendor emits
  something else, `temporal_unit_to_sample` rejects it with a `Media` error.
- Playback of HEVC MP4s in Windows players needs the "HEVC Video Extensions"
  (or a player with its own decoder); AV1 needs the "AV1 Video Extension".
  Browsers may not play HEVC at all.
- Not covered: 10-bit/HDR, B-frames (`ctts`), the `.clip` file format still
  stores no codec id.
