# ClipCore

Aplicación nativa de escritorio para Windows que captura gameplay de forma continua y guarda los últimos N segundos con un solo atajo (replay retroactivo).

> **Estado:** alpha. Captura real (WGC) y codificacion H.264 (Media Foundation, software) integradas en el motor; la UI y el protocolo IPC son funcionales. Falta audio, aceleracion por hardware y muxer MP4.

---

## Stack

- **Rust 2024** (1.85+), workspace con crates desacoplados.
- **Tauri 2** para el dashboard (HTML/CSS/JS sin bundler).
- **Named Pipes** de Windows + JSON con framing length-prefixed.
- **SQLite** para la biblioteca de clips.
- **Media Foundation / WGC / WASAPI** planificados para captura y audio reales.

## Requisitos (Windows)

1. Windows 10/11.
2. [Rust](https://rustup.rs) estable (MSVC). Verificado con 1.100.0.
3. Visual Studio Build Tools 2022 con la carga de trabajo **Desktop development with C++**.
4. WebView2 Runtime (viene con Windows 11 y con Edge actualizado).

## Compilar y ejecutar

```powershell
# Validar todo el workspace
cargo check --workspace

# Tests (incluye Named Pipes reales y flujo engine → guardar clip)
cargo test --workspace

# Terminal 1: motor de captura (escucha en \\.\pipe\clipcore-engine)
cargo run -p clipcore-engine

# Terminal 2: dashboard
cargo run -p clipcore-desktop
```

El motor arranca la captura automáticamente. El dashboard se conecta por el pipe, muestra el estado del buffer y permite guardar clips.

### Opciones del motor

```text
--pipe <NAME>         Named Pipe name (default: \\.\pipe\clipcore-engine)
--output-dir <PATH>   Clip library directory (default: %USERPROFILE%\Videos\ClipCore)
--no-autostart        Do not start replay capture on launch
--source <SRC>        Capture source: monitor:N | window:TITLE (default: monitor:0)
--simulated           Use the simulated packet ticker (no real capture/encode)
--config <PATH>       Engine config file (default: %APPDATA%\ClipCore\config.toml)
```

Variables de entorno del dashboard:

- `CLIPCORE_PIPE` — pipe alternativo.
- `CLIPCORE_DB` — ruta alternativa a `clips.db`.
- `CLIPCORE_CONFIG` — ruta del `config.toml` que se muestra en Ajustes (si el motor usa `--config`).

### Configuración persistente

El motor lee `config.toml` al arrancar. Prioridad: CLI > archivo > valores por defecto. Los cambios de fps, bitrate y fuente hechos desde el dashboard se guardan en ese archivo, así que sobreviven a un reinicio. Si el archivo no es válido, se renombra a `config.toml.bak` y el motor arranca con los valores por defecto. Detalle en `docs/adr/014-persistent-config.md`.

Ejemplo real (salida del motor tras `Reconfigure` 30/9000 y `SetSource window:desktop`):

```toml
# ClipCore engine configuration.
# Written by clipcore-engine when settings change over IPC; comments are not kept.

replay_duration_seconds = 60
replay_mode = "Auto"
encoding_resolution = "1920x1080"
target_fps = 30
target_bitrate_kbps = 9000
quality_preset = "Balanced"
hotkey_save = "Ctrl+Shift+F9"
capture_source_id = "window:desktop"
audio_enabled = true
```

`output_dir` solo aparece si se ha configurado; sin él se usa la carpeta de clips por defecto.

## Qué funciona hoy

- Buffer circular con índice temporal, evicción FIFO/edad y snapshots (`clipcore-replay`).
- Protocolo IPC tipado con framing y errores (`clipcore-ipc`).
- Transporte real sobre Named Pipes de Windows con servidor y cliente async (`clipcore-ipc::transport`).
- Motor con máquina de estados, pipeline real WGC + H.264 (o ticker simulado con `--simulated`), guardado de clips y SQLite (`clipcore-engine`).
- Dashboard Tauri 2 con estado en vivo, buffer, guardado, biblioteca, ajustes y fuentes (`clipcore-desktop`).
- 181 tests pasando en Windows (`cargo test --workspace`).

## Limitaciones actuales

- Captura real con WGC y codificacion H.264 por Media Foundation (**encoder software**; sin aceleracion por hardware todavia). `--simulated` mantiene el ticker simulado.
- Los clips se guardan como `.clip` v2 (contenedor binario propio) mas un `.h264` Annex-B reproducible con `ffplay`/VLC; no hay MP4 hasta integrar el muxer.
- Sin audio: `clipcore-audio` es un stub.
- Hotkey global `Ctrl+Shift+F9` en el engine: guarda el replay con el juego enfocado y sin dashboard (`--hotkey <COMBO>` / `--no-hotkey`). Si la combinación ya está en uso, el motor lo registra en el log y sigue sin hotkey.
- `Reconfigure` por IPC cambia los valores mostrados pero no reinicia el encoder en marcha.

## Estructura

```
apps/
  clipcore-engine/     Motor + servidor IPC (binario)
  clipcore-desktop/    Dashboard Tauri 2 (binario)
crates/
  clipcore-common/     Tipos, estado, config, errores
  clipcore-replay/     Buffer circular + snapshots
  clipcore-ipc/        Protocolo + transporte Named Pipe
  clipcore-capture/    Trait Capture + Mock
  clipcore-encoder/    Trait Encoder + Mock
  clipcore-media/      Trait Muxer + Mock
  clipcore-storage/    SQLite + rutas por defecto
  clipcore-performance/Governor (re-export)
  clipcore-ui-components/Temas y colores
  clipcore-capture-win/ Windows Graphics Capture (M1)
  clipcore-encoder-win/ Media Foundation H.264 (M2)
  clipcore-audio/      WASAPI (stub, M3)
docs/                  Arquitectura, ADRs, estado
```

## Roadmap

| Hito | Estado |
|------|--------|
| M0 — Arquitectura y workspace | ✅ |
| M1 — Captura real WGC/DXGI | ⬜ |
| M2 — Codificación H.264 (Media Foundation) | ⬜ |
| M3 — Audio WASAPI | ⬜ |
| M4 — Replay buffer | ✅ |
| M5 — Engine + IPC Named Pipes | ✅ |
| M6 — UI Tauri 2 | 🟡 funcional con fuentes reales y selector de fuente |
| M7 — Multi-GPU | 🟡 detección NVIDIA/AMD/Intel; validado solo en NVIDIA |
| M8 — Performance Governor | ✅ |
| M9 — Biblioteca SQLite | ✅ |
| M10 — Calidad de producto / instalador | 🟡 hotkey global (ADR-013) y configuración TOML persistente (ADR-014) hechos; instalador pendiente |

## Documentación

- `docs/ARCHITECTURE.md`
- `docs/STATE.md`
- `docs/adr/`
- `CONTINUAR_WINDOWS.md`
