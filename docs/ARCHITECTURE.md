# Architecture — ClipCore

**Fecha:** 2026-11-22  
**Estado:** M0 — Hipótesis inicial, sujeta a validación.

## Procesos

```
┌─────────────────────┐     Named Pipes (IPC)      ┌──────────────────────┐
│  clipcore-desktop   │ ◄────────────────────────► │  clipcore-engine     │
│  (GPUI / Tauri 2)   │                              │  (Rust + Win32/COM)  │
│  Dashboard, Config, │                              │  Capture → Encode    │
│  Library, Player    │                              │  Audio, Replay       │
└─────────────────────┘                              └──────────────────────┘
```

## Carga de crates (relaciones)

```
clipcore-common        ← base types, errors, config models
clipcore-ipc           ← protocol definition, serialization
clipcore-capture       ← abstract capture trait + frame types
clipcore-capture-win   ← Windows-specific WGC/DXGI implementation
clipcore-encoder       ← abstract encoder trait
clipcore-encoder-win   ← Media Foundation / NVENC / AMF backends
clipcore-audio         ← WASAPI loopback integration
clipcore-replay        ← circular compressed buffer + snapshot logic
clipcore-media         ← muxing, container (MP4) utilities
clipcore-storage       ← SQLite metadata + file management
clipcore-performance   ← governor, metrics collection
clipcore-ui-components ← shared GPUI components (if used)
clipcore-test-support  ← mocks, test fixtures
```

## Reglas de dependencia

- `clipcore-common` → **no depende** de ningún otro crate.
- `clipcore-capture` → no depende de `clipcore-storage`.
- `clipcore-encoder` → no depende de `clipcore-ui-components`.
- `clipcore-replay` → no depende de implementaciones concretas de encoder.
- La UI consume contratos y estados, no detalles internos de Direct3D.
- Evitar ciclos entre crates.

## Estado del motor (transiciones válidas)

```
Stopped → Initializing → Ready → Capturing → Reconfiguring → Saving → Recovering → Failed
Capturing → Ready (stop replay)
Ready → Capturing (start replay)
Any → Failed (error irrecoverable)
Failed → Recovering (auto-retry)
Recovering → Ready / Failed
Saving → Capturing (non-blocking save)
```

## Contratos clave

- `CaptureSource` enum: Window, Monitor, Application.
- `EncoderCapabilities`: vendor, codec, profile, level, resolutions, formats, fps, bitrate_modes.
- `ReplayBuffer`: append(compressed_packet), snapshot(time_range) → ClipExport.
- `EngineState`: Stopped | Initializing | Ready | Capturing | Reconfiguring | Saving | Recovering | Failed.
