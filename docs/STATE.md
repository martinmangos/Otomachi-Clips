# ClipCore — Project State

**Última actualización:** 2026-11-23

**Plataforma de desarrollo:** Windows (Rust 1.100.0, MSVC, VS Build Tools 2022, RTX 3060, WebView2 157)

| Hito | Estado | Notas |
|------|--------|-------|
| M0 — Investigación y arquitectura | ✅ Completo | Workspace, docs y contratos base. |
| M1 — Captura real de video | ⬜ Pendiente | Siguiente paso: WGC + fallback DXGI en `clipcore-capture-win`. |
| M2 — Codificación H.264 | ⬜ Pendiente | Media Foundation MFT; NVENC/AMF/VPL opcionales. |
| M3 — Audio WASAPI | ⬜ Pendiente | Loopback + micrófono + audio por proceso. |
| M4 — Replay buffer | ✅ Completo | Buffer circular, índice temporal, evicción FIFO/edad, snapshots. 11 tests. |
| M5 — Engine persistente e IPC | ✅ Completo | Protocolo Serde, framing, transporte Named Pipe async, servidor de engine y cliente. Tests unitarios + E2E. |
| M6 — UI | 🟡 Funcional | Dashboard Tauri 2 conectado por Named Pipe: estado, buffer, guardado, biblioteca, ajustes y fuentes. Datos de captura simulados. |
| M7 — Compatibilidad multi-GPU | ⬜ Pendiente | |
| M8 — Performance Governor | ✅ Completo | Máquina de estados con histéresis y `allowed_growth`. 4 tests. |
| M9 — Biblioteca y almacenamiento | ✅ Completo | SQLite (`clips.db`), guardado de `.clip`, listado y borrado (API de storage). |
| M10 — Calidad de producto | ⬜ Pendiente | Instalador MSI/NSIS, hotkey global, auto-update, telemetría local. |

## Completado en la sesión de Windows (2026-11-23)

- Rust 1.100.0 instalado y validado en Windows (`x86_64-pc-windows-msvc`).
- `cargo check --workspace` y `cargo test --workspace` sin errores ni warnings.
- **73 tests pasan** (antes solo 32: `clipcore-common/src/tests.rs` no estaba enlazado).
- Workspace normalizado: todos los crates heredan `version/edition/rust-version/license/authors`; ya no hay crates en `0.0.0`.
- Eliminado el workaround `patch-windows-future-0.2.1`: `windows-future 0.2.1` de crates.io compila correctamente en Windows.
- Implementado `clipcore-ipc::transport`:
  - `PipeServer` / `PipeClient` async sobre `tokio::net::windows::named_pipe`.
  - Framing length-prefixed con límite de 16 MiB.
  - Conexiones persistentes, detección de desconexión y reconexión por petición (`one_shot`).
- Añadido `MessageType::ErrorResponse` para errores de dominio en el protocolo.
- Implementado `EngineService`:
  - Máquina de estados (`Stopped → Initializing → Ready → Capturing`).
  - Buffer dimensionado por duración × FPS.
  - Ticker simulado a 30 Hz, snapshots de los últimos N segundos.
  - Guardado `.clip` + metadatos en SQLite.
  - `GetEngineStatus`, `StartReplay`, `StopCapture`, `SaveReplay`, `GetSources`, `GetConfig`, `Reconfigure`.
- Añadido binario `clipcore-engine` con servidor IPC, ticker, logging y cierre con Ctrl+C.
- Sustituido el stub de `clipcore-desktop` por una app **Tauri 2** real:
  - Dashboard, biblioteca, ajustes y fuentes.
  - Polling de estado cada 1.5 s, barra de buffer, guardado rápido y atajo interno `Ctrl+Shift+F9`.
  - Icono propio, `tauri.conf.json`, capabilities y UI vanilla (sin Node).
- Tests de integración nuevos:
  - `clipcore-ipc/tests/pipe_roundtrip.rs` — Named Pipe real.
  - `clipcore-engine/tests/ipc_server.rs` — engine + pipe + guardado de archivo.
- Repositorio limpio: `target/` deja de estar trackeado; `Cargo.lock` se mantiene versionado.

## Pruebas ejecutadas

```
cargo test --workspace
```

| Crate / target | Tests |
|----------------|-------|
| clipcore-common | 38 |
| clipcore-replay | 11 |
| clipcore-ipc (unit) | 10 |
| clipcore-ipc (pipe_roundtrip) | 1 |
| clipcore-engine (unit + service) | 5 |
| clipcore-engine (ipc_server E2E) | 1 |
| clipcore-storage | 1 |
| clipcore-capture | 1 |
| clipcore-encoder | 1 |
| clipcore-media | 1 |
| clipcore-performance | 0 (re-export; 4 tests viven en common) |
| clipcore-ui-components | 2 |
| clipcore-test-support | 1 |
| **Total** | **73** |

También validado:

- `cargo check --workspace --all-targets` → sin warnings.
- `cargo build --release -p clipcore-engine -p clipcore-desktop` → `Finished release profile in 2m 02s`.
  - `target/release/clipcore-engine.exe` (3.8 MB)
  - `target/release/clipcore-desktop.exe` (10.9 MB)

## Contratos actualizados

- `EngineState`: se añadió la transición **`Capturing → Ready`** (stop replay), ya documentada en `ARCHITECTURE.md`. Es una extensión compatible: no elimina transiciones existentes.
- `EngineState::as_str()`: nombre estable para IPC/UI.
- `clipcore-ipc::MessageType::ErrorResponse { message }`: variante aditiva para reportar errores.
- `clipcore-ipc::transport`: API nueva (Windows-only).
- `ReplayBuffer`: `Timestamp::from_nanos()` y `saturating_sub()` (aditivo).

## Bloqueos / deuda conocida

- No hay captura real todavía: el motor sintetiza paquetes de 2 KiB a 30 Hz.
- Los clips son `.clip` (formato binario propio), no MP4; falta el muxer real.
- `clipcore-capture-win`, `clipcore-encoder-win` y `clipcore-audio` siguen siendo stubs.
- El hotkey es interno del WebView; falta `RegisterHotKey` global.
- El instalador (MSI/NSIS) no se ha generado todavía.
- El engine no restaura configuración desde TOML; usa `EngineConfig::default()`.

## Próxima acción concreta

1. **M1:** implementar `clipcore-capture-win` con Windows Graphics Capture (D3D11 + frame pool) y un enumerador real de ventanas/monitores.
2. **M2:** implementar el encoder H.264 con Media Foundation (MFT hardware, fallback software).
3. Sustituir el ticker simulado por `Capture → Encoder → ReplayBuffer` reales, manteniendo el contrato IPC intacto.
4. Añadir hotkey global y build de instalador (M10).
