# ADR-023: Microphone mix and output scaling

## Context
Block 1 (ADR-022) stores `mic_enabled`, `mic_device_id` and `output_resolution`.
This block gives them behavior. Spec section 11 allows one mixed AAC track in the
first version; separate tracks come later.

## Decision
- **Sources.** The audio worker opens system loopback (`system_audio_enabled`)
  and/or the microphone (`AudioSource::Microphone`, or `Device(id)` when
  `mic_device_id` is set). Either may be on alone. `otomachi-audio` already asks
  WASAPI for 48 kHz stereo f32 (`AUTOCONVERTPCM`); `audio::to_stereo_48k` covers
  devices that fall back to their mix format (mono is duplicated, extra channels
  dropped, linear resampling per block).
- **Mix.** `audio::Mixer` keeps one `AudioTimeline` per source (QPC pts, same
  origin as the video, silence for gaps), releases output up to the shortest live
  track and sums with clamp to [-1, 1]. A source without data (idle loopback, mic
  glitch) is filled with silence after 50 ms, as before. One AAC encoder (48 kHz
  stereo) gets the result; the clip format is unchanged (one audio track).
- **Failures.** A microphone that cannot be opened logs a warning, the worker
  continues with system audio and sends `PipelineEvent::Warning`. The service
  stores it in `last_warning` (cleared when the pipeline restarts) and
  `EngineStatus.warning` (additive, `serde(default)`) exposes it. It never enters
  recovery. A source that disconnects later is retired from the mix (with a
  warning for the mic); if all sources end, the track ends and video continues.
- **Scaling.** `output_resolution` `1080p`/`720p` fits the captured frame inside
  1920x1080 / 1280x720 keeping aspect ratio, even sizes, never upscaling
  (`pipeline::fit_size`). `otomachi_encoder_win::bgra_scale_to_nv12` does bilinear
  scaling and the BGRA->NV12 conversion in one pass over the output (no extra
  full-frame buffer); `MfH264Encoder::encode_scaled_sync` calls it. The encoder,
  `StreamInfo`, MP4 and `stream_resolution` use the scaled size. `native` keeps
  the old path (identical output).
- `CaptureRunner` gets `set_mic` and `set_resolution` (default no-ops). The
  service pushes them when a runner is attached and before every settings restart
  (and restores them if the restart fails).

## Limits (shortcuts)
- No clock-drift correction between devices: each block is re-placed by its own
  QPC pts, so drift appears as occasional skipped or silent frames, not a growing
  offset. Device input latency (USB mics) is not compensated.
- A source that starts less than one AAC frame (21 ms) late is not padded.
- Output is released up to the slowest source, so jitter of one source delays the
  mix by up to ~50 ms.
- Bilinear without prefilter: fine up to ~2x downscale (1440p -> 1080p, 1080p ->
  720p), aliases more above that (4K -> 720p).
- CPU cost: see `docs/STATE.md` (scaler timings). Native has no extra cost.
