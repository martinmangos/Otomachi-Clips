# ADR-018: Atomic clip publish and engine log file

## Context
`.clip` and `.mp4` were written straight to their final path. A crash mid-write
left a truncated file in the library, and a failed MP4 left an orphan `.clip`
with no DB row. The engine also logged to stdout only, but the dashboard starts
it without a console, so failures left no trace.

## Decision
- Each writer writes `<final>.part`, flushes, then renames to the final path;
  on error the `.part` is removed.
- If the MP4 or the DB insert fails, the already published `.clip`/`.mp4` of
  that clip are removed (NotFound ignored).
- `EngineService::new` deletes stale `*.part` files directly inside the clips
  folder (not recursive) and logs the count.
- The engine logs to stdout and to `<config dir>/logs/engine.log` (no ANSI).
  The previous run's log is kept as `engine.log.1`. If the file cannot be
  opened, one warning is logged and stdout logging continues.

## Consequences
- The library only ever contains complete clips (rename is atomic on the same
  volume).
- Only current + previous run logs are kept; no size cap within a run
  (`shortcut:` comment in `main.rs`).
- Logging setup runs after argument parsing, so arg errors go to stderr only.
