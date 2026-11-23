# ClipCore — Project State

**Última actualización:** 2026-11-23

**Plataforma de desarrollo:** Windows (Rust 1.100.0, MSVC, VS Build Tools 2022, RTX 3060, WebView2 157)

| Hito | Estado | Notas |
|------|--------|-------|
| M0 — Investigación y arquitectura | ✅ Completo | Workspace, docs y contratos base. |
| M1 — Captura real de video | 🟡 Integrado | WGC monitor/ventana en `clipcore-capture-win`, integrado en el engine (hilo dedicado). Pendiente: DXGI fallback, zero-copy GPU, captura por aplicación. |
| M2 — Codificación H.264 | 🟡 Software integrado | `MfH264Encoder` (MFT síncrono "H264 Encoder MFT") + contrato ADR-008. Pendiente: camino hardware async (NVENC/AMF/QSV), muxer MP4. |
| M3 — Audio WASAPI | 🟡 Captura hecha | `clipcore-audio`: loopback, micrófono y dispositivo por id, modo compartido, f32 (ADR-010). Pendiente: AAC, muxado, integración en el engine, audio por proceso. |
| M4 — Replay buffer | ✅ Completo | Buffer circular, índice temporal, evicción FIFO/edad, snapshots. 11 tests. |
| M5 — Engine persistente e IPC | ✅ Completo | Protocolo Serde, framing, transporte Named Pipe async, servidor de engine y cliente. Tests unitarios + E2E. |
| M6 — UI | 🟡 Funcional | Dashboard Tauri 2 conectado por Named Pipe: estado, buffer, guardado, biblioteca, ajustes y fuentes reales (monitores/ventanas). Pendiente: selector de fuente que reinicie el pipeline, reproductor de clips. |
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
| clipcore-engine (unit + service + pipeline) | 14 |
| clipcore-engine (ipc_server E2E) | 1 |
| clipcore-engine (pipeline_real, captura real) | 1 |
| clipcore-storage | 1 |
| clipcore-capture | 1 |
| clipcore-encoder | 2 |
| clipcore-encoder-win | 5 |
| clipcore-audio (unit + wasapi) | 14 |
| clipcore-media | 1 |
| clipcore-performance | 0 (re-export; 4 tests viven en common) |
| clipcore-ui-components | 2 |
| clipcore-test-support | 1 |
| **Total** | **107** |

También validado:

- `cargo check --workspace --all-targets` → sin warnings.
- `cargo build --release -p clipcore-engine -p clipcore-desktop` → `Finished release profile in 2m 02s`.
  - `target/release/clipcore-engine.exe` (3.8 MB)
  - `target/release/clipcore-desktop.exe` (10.9 MB)

## Integración M1 + M2 en el engine (2026-11-23)

- `apps/clipcore-engine/src/pipeline.rs`: `WgcCapture` → recorte a pares → `MfH264Encoder` → canal → `EngineService`, en un hilo dedicado. CLI nuevo: `--source <monitor:N|window:TITULO>` y `--simulated`.
- `EngineService::handle_pipeline_event` (paquetes solo si `is_recording()`), `fail()` → `Failed`, `GetSources` real, resolución real en `ClipMetadata`.
- Guardado: snapshot recortado al primer keyframe (ADR-008), `.clip` **v2** (bloque `codec_config`) y `.h264` Annex-B reproducible (ver `docs/ARCHITECTURE.md`).
- `clipcore-capture-win::HighResTimer` (`timeBeginPeriod(1)`) para sostener 60 fps con polling.
- Medición (release, 1920x1080, RTX 3060 / pantalla 143 Hz, escritorio mayormente estático, objetivo 60 fps / 16 Mbps): ~57 frames/s codificados (CFR, repitiendo el último frame con fuente inactiva), ~20 frames reales/s entregados por WGC, 0 encodes lentos; bitrate real ~1.9 Mbps por el contenido casi estático.

## Audio WASAPI, parte 1 (2026-11-23)

- `clipcore-audio` (Windows-only, ADR-010):
  - `list_devices(DeviceKind::{Render, Capture})`: id, nombre amigable y marca de predeterminado.
  - `AudioCapture::start(AudioSource::{SystemLoopback, Microphone, Device(id)})` → `(captura, Receiver<AudioChunk>)`.
  - Modo compartido, pedido f32 48 kHz estéreo con conversión automática; si el dispositivo lo rechaza, formato del mix convertido a f32 en CPU.
  - Hilo propio con modo evento; `stop()` y `Drop` lo detienen y lo unen.
  - `pts_ns` desde la posición QPC de `GetBuffer` (dominio QPC).
- Verificado en esta máquina: 2 dispositivos de salida y 1 de captura detectados; loopback con un sonido reproducido entregó audio no silencioso (pico ≈ 0.25); el micrófono entregó ~48 chunks en 0.5 s.
- El loopback sin sonido no entrega paquetes (esperado); el crate no sintetiza silencio.

## Pruebas ejecutadas (tras la integración)

`cargo test --workspace` → **107 tests**, 0 fallos (incluye `clipcore-audio` 14, `clipcore-encoder-win` 5, `clipcore-engine` 14 unit + `ipc_server` + `pipeline_real` con captura real).

## Contratos actualizados

- `EngineState`: se añadió la transición **`Capturing → Ready`** (stop replay), ya documentada en `ARCHITECTURE.md`. Es una extensión compatible: no elimina transiciones existentes.
- `EngineState::as_str()`: nombre estable para IPC/UI.
- `clipcore-ipc::MessageType::ErrorResponse { message }`: variante aditiva para reportar errores.
- `clipcore-ipc::transport`: API nueva (Windows-only).
- `ReplayBuffer`: `Timestamp::from_nanos()` y `saturating_sub()` (aditivo).

## Bloqueos / deuda conocida

- El pipeline real usa encoder H.264 software y copia los frames a RAM (sin zero-copy); no hay audio.
- Los clips son `.clip` (formato binario propio), no MP4; falta el muxer real.
- Audio: sin AAC, sin muxado y sin integrar en el engine; `clipcore-audio` no tiene reconexión si el dispositivo desaparece. El camino hardware async del encoder está sin implementar.
- `Reconfigure` por IPC no reinicia el pipeline; borrar un clip no elimina su `.h264`.
- El hotkey es interno del WebView; falta `RegisterHotKey` global.
- El instalador (MSI/NSIS) no se ha generado todavía.
- El engine no restaura configuración desde TOML; usa `EngineConfig::default()`.

## Próxima acción concreta

1. **M3:** AAC, muxado de audio e integración de la captura WASAPI en el engine.
2. **M2b:** camino hardware async (NVENC/AMF/QSV) y muxer MP4.
3. Reiniciar el pipeline en `Reconfigure` y pausar captura/codificación en `Ready`.
4. Añadir hotkey global y build de instalador (M10).
