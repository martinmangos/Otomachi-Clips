# 🪟 OtomachiClips — Continuar en Windows

**Fecha de documentación:** 2026-11-23

**Plataforma objetivo:** Windows 10/11 (x86_64-pc-windows-msvc)

**Estado:** workspace validado; captura WGC, encoder H.264/HEVC/AV1 por Media Foundation, audio WASAPI (loopback + micrófono), MP4, bandeja y aviso de clip integrados. El detalle actual está en `docs/STATE.md`.

---

## ✅ Estado actual

| Área | Estado |
|------|--------|
| Workspace / toolchain | ✅ Rust 1.100.0, MSVC, VS Build Tools 2022 |
| `cargo check --workspace --all-targets` | ✅ Sin errores ni warnings |
| `cargo test --workspace` | ✅ **403 tests** (8 ignorados de hardware) |
| UI WinUI 3 | ✅ Dashboard, biblioteca, ajustes, bandeja y aviso de clip |
| IPC Named Pipes | ✅ Servidor, cliente y tests E2E |
| Captura WGC | ✅ M1 (monitor y ventana) |
| Encoder Media Foundation | ✅ M2 (H.264/HEVC/AV1 por hardware; software solo con permiso) |
| Audio WASAPI | ✅ M3 (loopback + micrófono mezclados en una pista AAC) |
| Instalador; hotkey global (hecho, ADR-013) | 🟡 M10 parcial (sin firma ni auto-update) |

El motor arranca, mantiene un buffer circular, atiende peticiones por Named Pipe y guarda clips en disco con metadatos SQLite. La captura real (WGC) y la codificación H.264 (Media Foundation) son los siguientes hitos.

---

## 🚀 Puesta en marcha

Requisitos:

1. Windows 10/11.
2. Rust estable con host MSVC (verificado con 1.100.0).
3. Visual Studio Build Tools 2022 con **Desktop development with C++**.
4. SDK de .NET 10.0.404 o posterior (dashboard WinUI 3).

```powershell
# Validar todo el workspace
cargo check --workspace --all-targets

# Ejecutar todos los tests (incluye Named Pipes reales y flujo engine → guardar clip)
cargo test --workspace

# Terminal 1: motor de captura
cargo run -p otomachi-engine

# Terminal 2: dashboard WinUI 3
dotnet run --project apps/otomachi-winui/src/OtomachiClips.App
```

El motor escucha en `\\.\pipe\otomachi-engine` y arranca la captura simulada automáticamente. El dashboard se conecta al pipe, consulta el estado cada 1.5 s y permite guardar clips.

### Opciones del motor

```text
--pipe <NAME>         Named Pipe name (default: \\.\pipe\otomachi-engine)
--output-dir <PATH>   Clip library directory (default: %USERPROFILE%\Videos\OtomachiClips)
--no-autostart        Do not start replay capture on launch
```

### Variables de entorno del dashboard

- `OTOMACHI_PIPE` — pipe alternativo.
- `OTOMACHI_DB` — ruta alternativa a `clips.db`.

### Build de release

```powershell
cargo build --release -p otomachi-engine
powershell -ExecutionPolicy Bypass -File scripts\build-winui-installer.ps1
```

Artefactos:

- `target/release/otomachi-engine.exe`
- `apps/otomachi-winui/releases/OtomachiClips.Desktop-win-Setup.exe` (y el portable)

---

## 📦 Estructura del proyecto

```
otoclips/
├── apps/
│   ├── otomachi-engine/        # Motor + servidor IPC (binario) ✅
│   │   ├── src/main.rs         # CLI, ticker, Ctrl+C
│   │   ├── src/service.rs      # Estado, buffer, guardado, SQLite
│   │   ├── src/server.rs       # Dispatch IPC
│   │   └── tests/ipc_server.rs # E2E engine + pipe + archivo
│   └── otomachi-winui/         # Dashboard WinUI 3 (C#, Native AOT) ✅
│       ├── src/OtomachiClips.App/     # XAML, bandeja y aviso
│       ├── src/OtomachiClips.Core/    # IPC, preferencias y biblioteca
│       └── tests/OtomachiClips.Core.Tests/
├── crates/
│   ├── otomachi-common/        # Tipos, estado, config, errores
│   ├── otomachi-replay/        # Buffer circular + snapshots
│   ├── otomachi-ipc/           # Protocolo + transporte Named Pipe
│   ├── otomachi-capture/       # Trait Capture + Mock
│   ├── otomachi-encoder/       # Trait Encoder + Mock
│   ├── otomachi-media/         # Trait Muxer + Mock
│   ├── otomachi-storage/       # SQLite + rutas por defecto
│   ├── otomachi-capture-win/   # WGC (stub, M1)
│   ├── otomachi-encoder-win/   # Media Foundation (stub, M2)
│   ├── otomachi-audio/         # WASAPI (stub, M3)
│   └── otomachi-test-support/  # Fixtures
└── docs/
    ├── ARCHITECTURE.md
    ├── STATE.md
    └── adr/
```

---

## 🧱 Arquitectura en una vista

```
┌─────────────────────┐   Named Pipes (JSON, length-prefixed)   ┌──────────────────────┐
│  WinUI 3 (C# AOT)   │ ◄─────────────────────────────────────► │  otomachi-engine     │
│  Dashboard/Library  │                                         │  EngineService       │
│  Dashboard/Library  │                                         │  ReplayBuffer        │
└─────────────────────┘                                         │  Storage (SQLite)    │
                                                                └──────────────────────┘
```

- **Protocolo:** `IpcMessage { sequence_id, message_type, payload }` serializado a JSON.
- **Framing:** `[4 bytes big-endian length][JSON]`; límite de 16 MiB por frame.
- **Transporte:** `tokio::net::windows::named_pipe`, servidor async con conexiones persistentes y cliente `one_shot` por petición.
- **Estado:** `Stopped → Initializing → Ready → Capturing`, con `Reconfiguring`, `Saving`, `Recovering` y `Failed`.
- **Buffer:** capacidad `replay_duration_seconds × target_fps` (mínimo 30 paquetes), evicción FIFO.
- **Guardado:** snapshot de los últimos N segundos → `.clip` → metadatos en `clips.db`.

Detalle completo en `docs/ARCHITECTURE.md` y decisiones en `docs/adr/`.

---

## 📋 Checklist de Windows

- [x] Migrar workspace a Windows
- [x] Validar `cargo check --workspace --all-targets`
- [x] Validar `cargo test --workspace` (189 tests)
- [x] Implementar UI WinUI 3 (Tauri retirado; ADR-029)
- [x] Implementar transporte IPC Named Pipes
- [x] Escribir integration tests (pipe + engine E2E)
- [x] Build `--release` de engine y desktop
- [x] Implementar captura WGC real (M1)
- [x] Implementar enumerador real de ventanas/monitores
- [x] Validar Media Foundation encoding + MP4 muxer (M2)
- [x] Implementar audio WASAPI loopback + AAC-LC muxing (M3)
- [x] Hotkey global con `RegisterHotKey` en el engine (M10, ADR-013)
- [x] Configuración persistente en TOML (M10, ADR-014)
- [x] Generar instalador NSIS (M10, ADR-015)
- [x] Pausar captura y codificación en estado `Ready` (0% CPU/GPU en reposo)
- [x] Autoarranque con Windows configurable en Ajustes (`HKCU\...\Run`)

---

## 🎯 Siguientes pasos

### M1 — Captura real (Windows Graphics Capture)

1. Implementar `otomachi-capture-win`:
   - Crear dispositivo D3D11 y `Direct3D11CaptureFramePool`.
   - Soportar monitor y ventana (`GraphicsCaptureItem`).
   - Copiar texturas a un staging texture legible por CPU o compartirlas con el encoder.
2. Implementar un enumerador real de monitores/ventanas para `GetSources`.
3. Sustituir el ticker simulado de `EngineService::record_tick()` por el flujo `Capture → Encoder → ReplayBuffer`, sin cambiar el contrato IPC.
4. Añadir integration test con captura de una ventana propia.

### M2 — Codificación H.264

1. Implementar `otomachi-encoder-win` con Media Foundation MFT (hardware, fallback software).
2. Convertir frames a NV12 y emitir `CompressedPacket` con PTS, duración y keyframes.
3. Validar que el MFT seleccionado usa hardware.
4. Reemplazar los paquetes simulados de 2 KiB por bitstream H.264 real.

### M3 — Audio

1. WASAPI loopback del dispositivo de salida.
2. Micrófono y, si es viable, captura por proceso.
3. Sincronización de audio con video en el buffer.

### M10 — Producto

1. Instalador MSI/NSIS y autoarranque opcional.
2. Persistencia de configuración (hoy se usa `EngineConfig::default()`).
3. Muxer MP4 real (hoy los clips son `.clip`).

---

## 🧪 Tests

```text
otomachi-common            38
otomachi-replay            11
otomachi-ipc (unit)        10
otomachi-ipc (pipe)         1
otomachi-engine (unit)      5
otomachi-engine (E2E)       1
otomachi-storage            1
otomachi-capture            1
otomachi-encoder            1
otomachi-media              1
otomachi-ui-components      2
otomachi-test-support       1
--------------------------------
Total                      73
```

Los tests de integración relevantes:

- `crates/otomachi-ipc/tests/pipe_roundtrip.rs` — Named Pipe real, petición/respuesta.
- `apps/otomachi-engine/tests/ipc_server.rs` — servidor + servicio + guardado de archivo y metadatos.

---

## 🛠️ Notas y problemas conocidos

- **Rust no está en PATH por defecto en esta máquina.** Añadir antes de compilar:

  ```powershell
  $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
  ```

- **PowerShell trata stderr de cargo como error.** Para logs, usar:

  ```powershell
  cmd /c "cargo test --workspace > test.log 2>&1"
  ```

- **El pipe es exclusivo.** `PipeServer` usa `first_pipe_instance`, así que un segundo motor falla al escuchar en el mismo nombre. Usar `--pipe` para ejecutar dos instancias.
- **Clips:** `%USERPROFILE%\Videos\OtomachiClips` (configurable con `--output-dir`).
- **Base de datos:** `clips.db` dentro del directorio de clips.
- **Formato de clip:** `.clip` es un contenedor binario temporal (`CLIPCORE` magic, legacy name kept on purpose, + packets), no MP4.
- **Hotkey:** `Ctrl+Shift+F9` es global y lo gestiona el engine (`RegisterHotKey`). `--hotkey <COMBO>` cambia la combinación y `--no-hotkey` la desactiva.
- **`windows-future`:** el workaround `patch-windows-future-0.2.1` se eliminó; la versión 0.2.1 de crates.io compila correctamente en Windows.

---

## 📚 Referencias

- `README.md` — inicio rápido.
- `docs/ARCHITECTURE.md` — procesos, protocolo, estado y contratos.
- `docs/STATE.md` — estado e hitos.
- `docs/adr/001-encoding-backend.md` — Media Foundation como encoder inicial.
- `docs/adr/006-ui-tauri2.md` — decisión de UI original (sustituida).
- `docs/adr/029-ui-winui3.md` — dashboard WinUI 3 actual.
- `docs/adr/007-ipc-named-pipes.md` — decisión de transporte.
- `AGENTS.md` — comandos y convenciones para agentes.

---

*Última actualización: 2026-11-23*
