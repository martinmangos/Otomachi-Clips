# OtomachiClips

Aplicación nativa de escritorio para Windows que captura gameplay de forma continua y guarda los últimos N segundos con un solo atajo (replay retroactivo).

> **Estado:** beta/funcional, aún no publicada. Motor en Rust (captura WGC, H.264/HEVC/AV1 por Media Foundation, audio WASAPI en AAC, MP4 propio, buffer de replay, atajo global) y dashboard nativo WinUI 3.

---

## Stack

- **Motor:** Rust 2024, workspace con crates desacoplados.
- **Dashboard:** C# sobre .NET 10, WinUI 3, Native AOT (`apps/otomachi-winui`).
- **Entre los dos:** Named Pipes de Windows + JSON con framing length-prefixed.
- **SQLite** para la biblioteca de clips.
- **Media Foundation / WGC / WASAPI** para captura y audio.
- **Velopack** para el instalador y las actualizaciones.

## Requisitos para compilar (Windows)

1. Windows 10 (19041) u 11.
2. [Rust](https://rustup.rs) estable (MSVC). Verificado con 1.100.0.
3. Visual Studio o Build Tools con las herramientas de C++ x64 y un Windows SDK. Verificado con Visual Studio 2026 y el SDK 10.0.26100.
4. SDK de .NET 10.0.404 o posterior.
5. Opcional: FFmpeg en el PATH (varios tests validan los MP4 con `ffprobe`/`ffmpeg` y sin él se saltan).

## Compilar y ejecutar

Desde la raíz. El motor se copia junto a la app al compilar, y la app lo arranca sola.

```powershell
cargo build -p otomachi-engine
dotnet run --project apps/otomachi-winui/src/OtomachiClips.App
```

El motor arranca la captura automáticamente. Al cerrar la ventana la app queda en la bandeja; en la bandeja, **Cerrar (seguir grabando)** deja la grabación en segundo plano y **Dejar de grabar y cerrar** la apaga. Qué grabar se elige con miniaturas en vivo desde Inicio, Ajustes o la bandeja ([ADR-034](docs/adr/034-visual-source-picker-and-plain-language.md)).

## Pruebas

```powershell
# Motor: formato, clippy y tests (incluye Named Pipes, captura y encoders reales)
pwsh -File scripts\check.ps1
```

```powershell
# Dashboard (desde apps/otomachi-winui; las pruebas de contrato usan el motor compilado)
dotnet test --project tests/OtomachiClips.Core.Tests
```

Lo que hay que comprobar a mano está en `docs/winui-verificacion.md`. Rendimiento: `tests/performance/README.md` y `scripts/benchmark.ps1`.

## Instalador

```powershell
pwsh -File scripts\build-installer.ps1 -Version 0.2.0
```

Compila el motor en release, publica el dashboard con Native AOT y empaqueta con Velopack en `apps/otomachi-winui/releases/` (`Setup.exe`, zip portable y paquete de actualización).

- **Por usuario:** no pide administrador; se instala en `%LOCALAPPDATA%\OtomachiClips.Desktop`. La configuración (`%APPDATA%\OtomachiClips`) y los clips quedan fuera y sobreviven a desinstalar.
- **Actualizaciones:** la app busca en los GitHub Releases de este repo, descarga en segundo plano e instala solo al pulsar «Reiniciar y actualizar» en Ajustes. Publicar es manual: subir el contenido de `releases/` a un release. Para probar sin publicar, `OTOMACHI_UPDATE_URL` apunta a una carpeta con otra versión (`-OutputDir`).
- **Firma:** `-SignParams` pasa los argumentos a signtool. Sin certificado, SmartScreen avisa.
- **Autoarranque:** interruptor «Abrir al iniciar Windows» en Ajustes > General.

Detalle en `docs/adr/029-ui-winui3.md`.

## Opciones del motor

```text
--pipe <NAME>         Named Pipe name (default: \\.\pipe\otomachi-engine)
--output-dir <PATH>   Clip library directory (default: %USERPROFILE%\Videos\OtomachiClips)
--no-autostart        Do not start replay capture on launch
--source <SRC>        Capture source: primary | monitor:N | auto | process:EXE | window:TITLE (default: primary)
--simulated           Use the simulated packet ticker (no real capture/encode)
--hotkey <COMBO>      Global save-replay hotkey (default: config)
--no-hotkey           Do not register the global save-replay hotkey
--config <PATH>       Engine config file (default: %APPDATA%\OtomachiClips\config.toml)
--no-audio            Do not capture system audio
--allow-software-encoder  Accept the CPU H.264 encoder if no hardware encoder works
```

Variables de entorno del dashboard:

- `OTOMACHI_PIPE` — pipe alternativo.
- `OTOMACHI_DB` — ruta alternativa a `clips.db`.
- `OTOMACHI_CONFIG` — ruta del `config.toml` si el motor usa `--config`.
- `OTOMACHI_UPDATE_URL` — carpeta o URL con un feed de Velopack, en lugar de GitHub.

## Configuración persistente

El motor lee `config.toml` al arrancar. Prioridad: CLI > archivo > valores por defecto. Los cambios hechos desde el dashboard se guardan en ese archivo. Si no es válido, se renombra a `config.toml.bak` y el motor arranca con los valores por defecto (ADR-014 y ADR-022). El log del motor está en `logs\engine.log` junto al `config.toml`; el de la app, en `logs\app.log`.

```toml
# OtomachiClips engine configuration.
# Written by otomachi-engine when settings change over IPC; comments are not kept.

replay_duration_seconds = 60
replay_mode = "Auto"
encoding_resolution = "1920x1080"
target_fps = 60
target_bitrate_kbps = 16000
quality_preset = "equilibrado"
hotkey_save = "Ctrl+Shift+F9"
capture_source_id = "primary"
system_audio_enabled = true
mic_enabled = false
output_resolution = "native"
replay_enabled = true
```

La duración del replay va hasta 60 s y los fps pueden ser 30, 60 o 120. Presets: `rendimiento` (30 fps, 8 Mbps), `equilibrado` (60, 16), `alta` (60, 30) y `personalizado`.

El códec (`video_codec = "h264" | "hevc" | "av1"`) se elige en Ajustes > Video como «Formato del video»; se ofrecen los que funcionan por hardware en el PC, con aviso en los lentos. Los clips HEVC/AV1 necesitan las extensiones de vídeo de Microsoft Store para reproducirse (ADR-021).

## Compatibilidad con cada PC

No hay una lista de tarjetas compatibles: el motor lo **detecta en cada equipo** (ADR-031 y ADR-033). Usa los encoders de Media Foundation que Windows registra, prueba que cada ruta codifique de verdad y mide su velocidad en un proceso aparte. El resultado se repite cuando cambian el driver, Windows o la app. En Ajustes aparecen los códecs que funcionan en ese PC, y los lentos se marcan con sus FPS.

Para ver lo que detecta un equipo (o enviarlo como informe):

```powershell
otomachi-engine --diagnose-encoders
```

Comprobado con grabación real hasta ahora: NVIDIA de escritorio e Intel integrada (incluida una híbrida Intel + NVIDIA). AMD, Intel Arc y Core Ultra todavía no tienen informe; la matriz está en [ADR-031](docs/adr/031-hardware-encoding-by-adapter.md).

## Limitaciones actuales

- Cada clip se guarda como `.mp4` y además como `.clip` (formato interno), de tamaño parecido.
- Audio: sin audio por aplicación; sin reconexión si el dispositivo desaparece.
- Sin respaldo DXGI Desktop Duplication. La pantalla completa exclusiva puede tapar el aviso.
- Instalador sin firmar.

## Estructura

```
apps/
  otomachi-engine/     Motor + servidor IPC (Rust)
  otomachi-winui/      Dashboard WinUI 3 (C#): Core, App, pruebas y voces
crates/                Librerías del motor
docs/                  Arquitectura, ADRs, estado
scripts/               check, instalador, benchmark
```

## Documentación

- `docs/ARCHITECTURE.md`
- `docs/STATE.md`
- `docs/adr/`
- `AGENTS.md` — referencia rápida y reglas para contribuir.
