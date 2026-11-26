# ADR-019: System tray and engine shutdown over IPC

## Context
The engine only stopped via Task Manager or Ctrl+C, and closing the dashboard
exited the app. The spec (§17) asks for a tray and for stopping the engine
from the UI.

## Decision
- New `MessageType::ShutdownEngine` (appended to the enum, wire format of the
  existing variants unchanged). The engine replies with `EngineStatusResponse`,
  flushes it, then wakes a `tokio::sync::Notify` passed to `run_server`. `main`
  selects on it next to Ctrl+C, so the same path runs: `shutdown_capture`, exit 0.
- Desktop: `shutdown_engine` command; a "Detener motor" button in Settings with
  the in-app confirm dialog.
- Tray (Tauri `tray-icon` feature, `tray.rs`): Abrir OtomachiClips, Guardar clip
  (configured duration), Iniciar/Detener replay (one item; the action is chosen
  from the live status), Salir (el motor sigue), Detener motor y salir.
  Left click shows the window. A 2 s poll of `GetEngineStatus` updates the
  toggle text and disables engine items while offline. IPC errors are logged.
- Closing the window (X) hides it to the tray; exit is from the tray menu.

## Consequences
- `run_server` takes a `shutdown: Arc<Notify>` argument.
- Older engines answer `ShutdownEngine` with a deserialization failure, so the
  UI shows an error and the engine keeps running.
- No single-instance guard: launching the app again while it is hidden opens a
  second window and tray icon.
- The tray menu is not covered by automated tests (needs a real desktop).
