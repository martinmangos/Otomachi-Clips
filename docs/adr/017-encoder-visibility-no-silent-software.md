# ADR-017: Encoder visible via IPC, no silent software fallback

## Context
`MfH264Encoder::new` prefers hardware MFTs but falls back to the CPU H.264 MFT
with only a `warn!`. The user could record for hours on the CPU without knowing,
against spec §8 (hardware encoding) and the MVP §33 goal.

## Decision
- `StreamInfo` carries `backend` and `hardware`. The pipeline checks the created
  encoder with `check_encoder_allowed`; a software encoder without opt-in ends the
  pipeline with `PipelineEvent::Fatal` ("No hardware H.264 encoder available ...").
- Opt-in: `allow_software_encoder` in the TOML config (default `false`, additive)
  or `--allow-software-encoder` on the engine.
- `EngineStatus` gains `encoder`, `encoder_hardware`, `last_error` (all
  `#[serde(default)]`, so old JSON parses). The service sets `encoder` from the
  stream info and `last_error` in `fail()`; both are cleared when the pipeline
  restarts (`reset_stream`).
- The dashboard shows "Encoder: <name> (hardware|CPU)" and a visible problem
  banner when `last_error` is set.

## Consequences
- Machines without a working hardware MFT now fail with a clear message instead of
  recording on the CPU; they must opt in explicitly.
- `MfH264Encoder` is unchanged: it still falls back internally, the engine decides.
- The failure is detected after the encoder is created, so the CPU encoder is
  briefly initialized before being dropped.
