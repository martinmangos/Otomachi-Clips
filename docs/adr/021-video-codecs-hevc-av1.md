# ADR-021: HEVC and AV1 through Media Foundation

## Context
The encoder path was H.264 only. NVIDIA, AMD and Intel hardware encode HEVC
and (RTX 40+, RX 7000+, Arc) AV1, which give smaller clips at equal quality.

## Decision
- One Media Foundation backend for all vendors: `MfVideoEncoder` (alias
  `MfH264Encoder`) takes `EncoderSettings.codec: otomachi_common::Codec`
  (`h264` default, `hevc`, `av1`; serde lowercase). The same enumeration,
  async-unlock and event-driven code path serves every vendor MFT
  (`list_video_encoders(codec)`). Input stays NV12 from the CPU conversion.
- Not native SDKs (NVENC, AMF, VPL) for now: three SDKs and three code paths
  for the same result; MF already reaches all three vendors' hardware. Revisit
  only if MF limits (rate-control control, latency, zero-copy D3D input) bite.
- Only H.264 has a software fallback (Microsoft MFT). HEVC/AV1 without a
  hardware MFT fail with `OtomachiError::Unsupported`. Note: this PC also lists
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
- MP4 (`otomachi-media`): `Mp4Writer::new_with_codec(codec)`; `new` stays
  H.264. HEVC: `hvc1` + `hvcC` (profile/tier/level/compat/constraint flags,
  chroma format and bit depth parsed from the SPS; VPS/SPS/PPS arrays complete;
  4-byte lengths; VPS/SPS/PPS/AUD removed from samples). AV1: `av01` + `av1C`
  (fields parsed from the sequence header OBU; `configOBUs` = that OBU; samples
  = temporal units without temporal delimiters, OBUs with size fields).
- `StreamInfo.codec` carries the codec from the pipeline to the service, which
  passes it to the MP4 writer. The pipeline still hardcodes H.264; selection
  through config/IPC/UI is phase B.

## Consequences
- Verified here (NVIDIA desktop): NVIDIA HEVC hardware encode; `hvc1` MP4 accepted by
  ffprobe (`codec_name=hevc`, 640x360, 60 frames) and decoded by ffmpeg without
  errors; `hvcC` checked against the real NVIDIA VPS/SPS/PPS.
- Not verified: AV1 on that PC (its GPU has no AV1 encoder), NVIDIA and AMD
  AV1 MFTs, AMD HEVC.
- Intel AV1 (verified on an Intel UHD laptop, encoder to MP4 to ffprobe/ffmpeg,
  CPU frame input): the MFT wraps its output in IVF (`DKIF` file header on the
  first sample, a 12-byte frame header on every sample) and does not expose
  `MF_MT_MPEG_SEQUENCE_HEADER`. The encoder strips that framing, for AV1 only
  and only when the declared frame size matches, before the keyframe test and
  the in-band codec config. Without this, frame header bytes are read as OBUs.
- AV1 contract after that step: one temporal unit per packet in the AV1
  low-overhead format (OBUs with `obu_has_size_field = 1`).
  `temporal_unit_to_sample` does not validate all of it: it accepts a size-less
  OBU, so some malformed input passes without a `Media` error.
- Playback of HEVC MP4s in Windows players needs the "HEVC Video Extensions"
  (or a player with its own decoder); AV1 needs the "AV1 Video Extension".
  Browsers may not play HEVC at all.
- Not covered: 10-bit/HDR, B-frames (`ctts`), the `.clip` file format still
  stores no codec id.

## Addendum: selection and validation (phase B)
- `EngineConfig.video_codec` (default `h264`, `#[serde(default)]` keeps old
  TOML files valid) feeds `PipelineConfig.codec`; the `CaptureRunner::restart`
  trait method takes the codec. The ADR-017 software rule is unchanged: only
  H.264 may use the CPU encoder.
- IPC (additive): `Reconfigure` gains `#[serde(default)] codec: Option<String>`
  (old `{"Reconfigure":{"fps":..,"bitrate_kbps":..}}` still parses; `None` keeps
  the current codec), `GetEncoders` / `EncodersResponse(Vec<EncoderEntry>)`,
  `EngineStatus.codec` (active stream) and `ipc::EngineConfig.video_codec`
  (configured, so the UI shows the right selection before a stream starts).
- Validation at the trust boundary (`EngineService::reconfigure`): the string
  must be `h264|hevc|av1`; a codec other than H.264 and other than the current
  one needs a hardware encoder in `GetEncoders` data, else `Unsupported` ->
  `ErrorResponse` and nothing restarts or is saved. A change restarts the
  pipeline like any `Reconfigure` (ADR-009/016: buffers cleared) and persists.
- Simulated mode (`--simulated`) offers only a fixed H.264 entry.
- UI: Settings lists codecs with a hardware encoder (plus the configured one,
  labelled "sin encoder hardware" if it is no longer available). The player reads
  the codec from the MP4 (`hvcC`/`av1C` in the last 4 MiB) only when playback
  fails, to explain that the Microsoft Store extension is missing.
- Known limit: a persisted HEVC/AV1 whose encoder disappears (GPU swap) makes the
  pipeline fail and enter the ADR-020 recovery until the user picks another codec.
