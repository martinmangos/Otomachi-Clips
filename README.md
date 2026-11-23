# ClipCore

Aplicación nativa de escritorio para Windows que captura gameplay de forma continua y guarda los últimos N segundos con un solo atajo (replay retroactivo).

> **Estado:** alpha temprana. El motor usa captura/encode simulados; la UI y el protocolo IPC ya son funcionales. La captura real con Windows Graphics Capture y la codificación con Media Foundation son los siguientes hitos (M1/M2).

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
```

Variables de entorno del dashboard:

- `CLIPCORE_PIPE` — pipe alternativo.
- `CLIPCORE_DB` — ruta alternativa a `clips.db`.

## Qué funciona hoy

- Buffer circular con índice temporal, evicción FIFO/edad y snapshots (`clipcore-replay`).
- Protocolo IPC tipado con framing y errores (`clipcore-ipc`).
- Transporte real sobre Named Pipes de Windows con servidor y cliente async (`clipcore-ipc::transport`).
- Motor con máquina de estados, ticker de captura simulada, guardado de clips y SQLite (`clipcore-engine`).
- Dashboard Tauri 2 con estado en vivo, buffer, guardado, biblioteca, ajustes y fuentes (`clipcore-desktop`).
- 73 tests pasando en Windows.

## Limitaciones actuales

- La captura y la codificación son **simuladas** (paquetes de 2 KiB a 30 Hz).
- Los clips se guardan como `.clip` (contenedor binario propio), no MP4, hasta integrar el muxer.
- El atajo `Ctrl+Shift+F9` funciona dentro del dashboard; el hotkey global de Windows llega con M10.
- Los backends `clipcore-capture-win`, `clipcore-encoder-win` y `clipcore-audio` son stubs.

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
  clipcore-capture-win/ WGC (stub, M1)
  clipcore-encoder-win/ Media Foundation (stub, M2)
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
| M6 — UI Tauri 2 | 🟡 funcional con datos simulados |
| M7 — Multi-GPU | ⬜ |
| M8 — Performance Governor | ✅ |
| M9 — Biblioteca SQLite | ✅ |
| M10 — Calidad de producto / instalador | ⬜ |

## Documentación

- `docs/ARCHITECTURE.md`
- `docs/STATE.md`
- `docs/adr/`
- `CONTINUAR_WINDOWS.md`
