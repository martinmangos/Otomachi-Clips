# OtomachiClips

Aplicación nativa de escritorio para Windows que captura gameplay de forma continua y guarda los últimos N segundos con un solo atajo (replay retroactivo).

> **Estado:** beta/funcional. Captura real (WGC), codificación H.264 (Media Foundation), captura de audio WASAPI con pista AAC-LC en contenedor MP4 propio, buffer circular de replay retroactivo, UI Tauri 2, hotkey global (`Ctrl+Shift+F9`), persistencia TOML, pausa en reposo (`Ready`) y autoarranque con Windows integrados.

---

## Stack

- **Rust 2024** (1.85+), workspace con crates desacoplados.
- **Tauri 2** para el dashboard (HTML/CSS/JS sin bundler).
- **Named Pipes** de Windows + JSON con framing length-prefixed.
- **SQLite** para la biblioteca de clips.
- **Media Foundation / WGC / WASAPI** para captura y audio reales.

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

# Terminal 1: motor de captura (escucha en \\.\pipe\otomachi-engine)
cargo run -p otomachi-engine

# Terminal 2: dashboard
cargo run -p otomachi-desktop
```

El motor arranca la captura automáticamente. El dashboard se conecta por el pipe, muestra el estado del buffer y permite guardar clips.

Si al abrir el dashboard el motor no está en marcha, el dashboard lanza `otomachi-engine.exe` desde su misma carpeta (sin ventana de consola). El motor **no se cierra** al cerrar el dashboard, para que el replay siga activo; para detenerlo usa **Detener motor** en Ajustes o **Detener motor y salir** en el icono de la bandeja del sistema. Cerrar la ventana (X) la oculta en la bandeja; para salir usa el menú de la bandeja.

## Dashboard WinUI 3 (en transición)

`apps/otomachi-winui/` es la nueva interfaz nativa (C#, WinUI 3, Native AOT). Usa el mismo motor y sustituirá a la de Tauri cuando se complete `docs/winui-parity.md`. Decisiones y mediciones en `docs/adr/029-ui-winui3.md`.

Requisitos extra: SDK de .NET 10.0.404 o posterior y las herramientas de C++ de Visual Studio.

```powershell
# Desde la raíz. El motor se copia junto a la app al compilar.
cargo build -p otomachi-engine
dotnet run --project apps/otomachi-winui/src/OtomachiClips.App

# Pruebas (desde apps/otomachi-winui; las de contrato usan el motor compilado)
cd apps/otomachi-winui
dotnet test --project tests/OtomachiClips.Core.Tests

# Instalador Velopack (desde la raíz) -> apps/otomachi-winui/releases/
powershell -ExecutionPolicy Bypass -File scriptsuild-winui-installer.ps1
```

Las dos interfaces comparten biblioteca, configuración y `ui-prefs.txt`: no las abras a la vez, porque ambas mostrarían avisos y subirían los clips.

## Instalador

Genera un instalador NSIS para Windows con el dashboard y el motor (sidecar):

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1
```

El script compila el motor en release, lo copia a `apps/otomachi-desktop/binaries/` con el nombre que exige Tauri, instala `tauri-cli ^2` si falta (tarda varios minutos la primera vez) y ejecuta `cargo tauri build --bundles nsis` con `apps/otomachi-desktop/tauri.installer.conf.json`. El resultado se copia a `dist/OtomachiClips_<versión>_x64-setup.exe`.

Detalles:

- **Instalación por usuario:** no pide administrador; se instala en `%LOCALAPPDATA%\OtomachiClips`.
- **WebView2:** si falta el runtime, el instalador lo descarga (modo `downloadBootstrapper`).
- **Primera build:** Tauri descarga NSIS automáticamente; requiere conexión.
- **Sin firma de código:** Windows SmartScreen puede avisar al ejecutar el instalador.
- **Motor:** el instalador deja `otomachi-engine.exe` junto a `OtomachiClips.exe`. Una build de `cargo tauri build` sin el overlay `tauri.installer.conf.json` genera un instalador **sin motor**; usa siempre el script.
- **Autoarranque con Windows:** configurable con un toggle en los Ajustes del dashboard (escribe en `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).
- **Pendiente:** firma de código.
- El hotkey global ya no forma parte de M10 (ver AGENTS.md).

### Opciones del motor

```text
--pipe <NAME>         Named Pipe name (default: \\.\pipe\otomachi-engine)
--output-dir <PATH>   Clip library directory (default: %USERPROFILE%\Videos\OtomachiClips)
--no-autostart        Do not start replay capture on launch
--source <SRC>        Capture source: monitor:N | window:TITLE (default: monitor:0)
--simulated           Use the simulated packet ticker (no real capture/encode)
--config <PATH>       Engine config file (default: %APPDATA%\OtomachiClips\config.toml)
```

Variables de entorno del dashboard:

- `OTOMACHI_PIPE` — pipe alternativo.
- `OTOMACHI_DB` — ruta alternativa a `clips.db`.
- `OTOMACHI_CONFIG` — ruta del `config.toml` que se muestra en Ajustes (si el motor usa `--config`).

### Configuración persistente

El motor lee `config.toml` al arrancar. Prioridad: CLI > archivo > valores por defecto. Los cambios de fps, bitrate y fuente hechos desde el dashboard se guardan en ese archivo, así que sobreviven a un reinicio. Si el archivo no es válido, se renombra a `config.toml.bak` y el motor arranca con los valores por defecto. Detalle en `docs/adr/014-persistent-config.md`.

El motor escribe su log en `logs\engine.log` junto al `config.toml` (por defecto `%APPDATA%\OtomachiClips\logs\engine.log`); el log de la ejecución anterior queda como `engine.log.1`.

Ejemplo real (salida del motor tras `Reconfigure` 30/9000 y `SetSource window:desktop`):

```toml
# OtomachiClips engine configuration.
# Written by otomachi-engine when settings change over IPC; comments are not kept.

replay_duration_seconds = 60
replay_mode = "Auto"
encoding_resolution = "1920x1080"
target_fps = 30
target_bitrate_kbps = 9000
quality_preset = "personalizado"
hotkey_save = "Ctrl+Shift+F9"
capture_source_id = "window:desktop"
system_audio_enabled = true
mic_enabled = false
output_resolution = "native"
replay_enabled = true
```

`output_dir` y `mic_device_id` solo aparecen si se han configurado; sin `output_dir` los clips van a la carpeta de la biblioteca (`clips.db`), que no se mueve nunca. Todo se cambia desde la app con el mensaje IPC `UpdateSettings` (ADR-022): duración del replay (5-600 s), atajo global, Instant Replay activado, carpeta de clips, audio del sistema, micrófono, resolución de salida (`native`, `1080p`, `720p`), preset (`rendimiento` 30/8000, `equilibrado` 60/16000, `alta` 60/30000, `personalizado`), fps (30 o 60), bitrate y códec. Las claves antiguas (`audio_enabled`, `quality_preset = "Balanced"`) se siguen leyendo. El micrófono y la resolución de salida se guardan, pero su efecto en el vídeo llega con el bloque 2.

El códec de vídeo (`video_codec = "h264" | "hevc" | "av1"`, por defecto `h264`) se elige en Settings; solo se ofrecen los códecs con encoder por hardware en el PC. Los clips HEVC/AV1 necesitan las extensiones «HEVC Video Extensions» / «AV1 Video Extension» de Microsoft Store para reproducirse (ADR-021).

## Qué funciona hoy

- Buffer circular con índice temporal, evicción FIFO/edad y snapshots (`otomachi-replay`).
- Protocolo IPC tipado con framing y errores (`otomachi-ipc`).
- Transporte real sobre Named Pipes de Windows con servidor y cliente async (`otomachi-ipc::transport`).
- Motor con máquina de estados, pipeline real WGC + H.264 (o ticker simulado con `--simulated`), guardado de clips y SQLite (`otomachi-engine`).
- Dashboard Tauri 2 con estado en vivo, buffer, guardado, biblioteca, ajustes y fuentes (`otomachi-desktop`).
- 181 tests pasando en Windows (`cargo test --workspace`).

## Limitaciones actuales

- Encoders por hardware vía Media Foundation (H.264, HEVC, AV1). Solo probado en NVIDIA RTX 3060 (H.264 y HEVC); AMD, Intel y AV1 sin probar. La CPU solo se usa con `allow_software_encoder` (solo H.264).
- Copia de cada frame GPU→CPU y conversión BGRA→NV12 en CPU (sin ruta zero-copy).
- Audio: solo audio del sistema (loopback); sin micrófono en el motor ni audio por aplicación.
- Cada clip se guarda como `.mp4` y además como `.clip` (formato interno).
- Hotkey global `Ctrl+Shift+F9` en el engine: guarda el replay con el juego enfocado y sin dashboard (`--hotkey <COMBO>` / `--no-hotkey`). Si la combinación ya está en uso, el motor lo registra en el log y sigue sin hotkey.
- Sin protección de instancia única en el dashboard.

## Estructura

```
apps/
  otomachi-engine/     Motor + servidor IPC (binario)
  otomachi-desktop/    Dashboard Tauri 2 (binario)
crates/
  otomachi-common/     Tipos, estado, config, errores
  otomachi-replay/     Buffer circular + snapshots
  otomachi-ipc/        Protocolo + transporte Named Pipe
  otomachi-capture/    Trait Capture + Mock
  otomachi-encoder/    Trait Encoder + Mock
  otomachi-media/      Trait Muxer + Mock
  otomachi-storage/    SQLite + rutas por defecto
  otomachi-performance/Governor (re-export)
  otomachi-ui-components/Temas y colores
  otomachi-capture-win/ Windows Graphics Capture (M1)
  otomachi-encoder-win/ Media Foundation H.264 (M2)
  otomachi-audio/      WASAPI (stub, M3)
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
| M10 — Calidad de producto / instalador | 🟡 hotkey global (ADR-013) y configuración TOML persistente (ADR-014) hechos; instalador NSIS con el motor como sidecar (ADR-015); pendiente autoarranque y firma |

## Documentación

- `docs/ARCHITECTURE.md`
- `docs/STATE.md`
- `docs/adr/`
- `CONTINUAR_WINDOWS.md`
