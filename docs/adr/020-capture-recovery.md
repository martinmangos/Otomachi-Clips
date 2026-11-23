# ADR-020: Capture recovery by pipeline restart

## Context
Any real-pipeline failure (WGC error, D3D device removed, encoder error, closed
window) arrives as `PipelineEvent::Fatal` and left the engine in `Failed` until
the user restarted it.

## Decision
- Real pipeline only. `Fatal` from the current generation (ADR-009 drops stale
  ones) sets `last_error`, enters `Recovering` and returns a `RecoveryRetry
  { token, delay }` from `handle_pipeline_event`. Delays: 1, 2, 4, 8, 16 s
  (`RECOVERY_BACKOFF`, 5 attempts), each logged at warn.
- `forward_events` spawns a task that sleeps without the service lock and calls
  `EngineService::retry_recovery(token)`, which restarts the pipeline with the
  same source/config (fresh thread, D3D device and encoder) through the runner
  restart path of `SetSource`/`Reconfigure`. A failed restart schedules the next
  attempt.
- Success is the `Stream` event of the new generation: back to `Capturing` if it
  was recording, else `Ready` with the runner paused (ADR-016). Buffers are
  cleared (pts timeline restarts); `last_error` is cleared.
- After the last attempt: `Failed`, `last_error` = "Capture failed and could not
  recover after 5 attempts: <reason>".
- `SetSource`/`Reconfigure` that restart the pipeline bump the token (pending
  retries become no-ops) and leave `Recovering`/`Failed`; `Failed` accepts only
  `Ready` as next state. `StartReplay`/`StopCapture` during `Recovering` only
  change the state to restore.
- The dashboard shows "Recovering capture..." plus the red `last_error` banner.

## Consequences
- No DXGI-specific device-lost detection: every `Fatal` is handled alike.
- Clips in the buffer at failure time are lost; a failure while saving is not
  retried (the save holds the service lock).
- Not exercised against real hardware failures; covered by `FakeRunner` tests.

## Addendum (2026-11-23)

- During an attempt the runner is resumed, even when recovering from `Ready`: a paused pipeline never emits its stream event. `finish_recovery` pauses it again if the engine was not recording.
- A restarted pipeline that emits no stream within `RECOVERY_STREAM_TIMEOUT` (10 s, e.g. a minimized window) counts as a failed attempt, so recovery can no longer hang in `Recovering`.
