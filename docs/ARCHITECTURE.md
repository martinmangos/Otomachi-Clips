# Architecture — ClipCore

**Fecha:** 2026-11-23

**Estado:** M0/M4/M5/M8/M9 completos. M6 funcional con captura simulada. M1 (WGC), M2 (Media Foundation) y M3 (WASAPI) pendientes.

## Procesos

```
┌──────────────────────────┐        Named Pipes (IPC)        ┌──────────────────────────┐
│  clipcore-desktop        │ ◄─────────────────────────────► │  clipcore-engine         │
│  Tauri 2 + WebView2      │                                 │  EngineService           │
│  Dashboard, Library,     │                                 │  Capture → Encode →      │
│  Settings                │                                 │  ReplayBuffer → Storage  │
└──────────────────────────┘                                 └──────────────────────────┘
```

Dos procesos independientes:

- **`clipcore-engine`** — dueño de la captura, el buffer y la persistencia. Sobrevive al cierre de la UI.
- **`clipcore-desktop`** — dashboard Tauri 2. No captura ni escribe clips; solo habla con el motor por IPC y lee metadatos de SQLite.

## Carga de crates

```
clipcore-common        ← tipos base, estado, errores, configuración, performance
clipcore-ipc           ← protocolo Serde + transporte Named Pipe (Windows)
clipcore-capture       ← trait Capture + implementación mock
clipcore-capture-win   ← WGC / DXGI (stub, M1)
clipcore-encoder       ← trait Encoder + implementación mock
clipcore-encoder-win   ← Media Foundation / NVENC / AMF (stub, M2)
clipcore-audio         ← WASAPI loopback (stub, M3)
clipcore-replay        ← buffer circular + snapshots
clipcore-media         ← muxing / contenedor (mock; MP4 pendiente)
clipcore-storage       ← SQLite + rutas por defecto
clipcore-performance   ← governor (re-export de common)
clipcore-ui-components ← temas y colores compartidos
clipcore-test-support  ← mocks y fixtures
```

Aplicaciones:

- `clipcore-engine` — binario + librería (`service`, `server`).
- `clipcore-desktop` — binario Tauri 2 + UI estática.

## Reglas de dependencia

- `clipcore-common` → **no depende** de ningún otro crate.
- `clipcore-capture` → no depende de `clipcore-storage`.
- `clipcore-encoder` → no depende de `clipcore-ui-components`.
- `clipcore-replay` → no depende de implementaciones concretas de encoder.
- `clipcore-ipc` → depende de `clipcore-common`; el módulo `transport` es Windows-only.
- La UI consume contratos IPC y metadatos, no detalles de Direct3D.
- Evitar ciclos entre crates.

## Flujo de datos actual

```
ticker 30 Hz ──► EngineService::record_tick() ──► ReplayBuffer (paquetes simulados 2 KiB)
                                                        │
SaveReplay (IPC) ───────────────────────────────────────┴──► snapshot últimos N s
                                                               │
                                                               ├─► archivo .clip
                                                               └─► clips.db (SQLite)
```

1. `EngineService::new()` valida la configuración, crea el directorio de clips, abre `clips.db` y dimensiona el buffer.
2. Con autostart, el motor transita `Stopped → Initializing → Ready → Capturing`.
3. Un ticker Tokio de 33 ms llama a `record_tick()`, que añade un paquete comprimido simulado (2 KiB, keyframe cada segundo) y actualiza el Performance Governor.
4. La UI consulta `GetEngineStatus` cada 1.5 s y muestra estado y ocupación del buffer.
5. `SaveReplay` toma un snapshot de los últimos N segundos, escribe el archivo y registra los metadatos.

En M1/M2 solo cambia el origen de los paquetes: `record_tick()` se sustituye por `Capture → Encoder → ReplayBuffer`. El contrato IPC no cambia.

## Máquina de estados

`EngineState` (`clipcore-common/src/state.rs`) define transiciones válidas:

| Desde | Hacia |
|-------|-------|
| `Stopped` | `Initializing` |
| `Initializing` | `Ready`, `Failed` |
| `Ready` | `Capturing`, `Reconfiguring`, `Failed` |
| `Capturing` | `Ready`, `Reconfiguring`, `Saving`, `Failed` |
| `Reconfiguring` | `Capturing`, `Ready`, `Failed` |
| `Saving` | `Capturing` |
| `Recovering` | `Ready`, `Failed` |
| `Failed` | — (terminal; requiere reinicio) |

Notas de implementación:

- `Capturing → Ready` detiene el replay sin cerrar el proceso ni vaciar el buffer.
- `Saving` es síncrono en el servicio actual: se entra, se escribe el clip y se vuelve a `Capturing` si se estaba grabando.
- `EngineState::as_str()` expone nombres estables (`"Stopped"`, `"Capturing"`, …) usados por IPC y la UI.
- `Failed` es terminal en la máquina actual; `Recovering` existe para el futuro flujo de auto-recuperación.

## Protocolo IPC

### Mensaje

```rust
pub struct IpcMessage {
    pub sequence_id: u64,          // correlación petición/respuesta
    pub message_type: MessageType, // discriminante + datos
    pub payload: Option<String>,   // JSON opcional
}
```

Serialización JSON con Serde. `sequence_id` lo genera el cliente (contador atómico).

### Operaciones

| Petición | Respuesta correcta | Respuesta de error |
|----------|--------------------|--------------------|
| `GetEngineStatus` | `EngineStatusResponse(EngineStatus)` | — |
| `StartReplay` | `EngineStatusResponse` | `ErrorResponse` |
| `StopCapture` | `EngineStatusResponse` | `ErrorResponse` |
| `SaveReplay { name, duration_seconds }` | `ReplaySaved { clip_id, path }` | `ErrorResponse` |
| `GetSources` | `SourcesResponse(Vec<CaptureSourceInfo>)` | — |
| `GetConfig` | `ConfigResponse(EngineConfig)` | — |
| `Reconfigure { fps, bitrate_kbps }` | `EngineStatusResponse` | `ErrorResponse` |

`EngineStatus` contiene `state`, `fps`, `bitrate_kbps`, `replay_duration_seconds`, `buffer_usage_percent` e `is_recording`.

`ErrorResponse { message }` es aditivo: permite reportar errores de dominio sin cerrar la conexión.

### Framing

```
[4 bytes big-endian: longitud del JSON][JSON UTF-8]
```

- Límite duro: **16 MiB** (`MAX_FRAME_LEN`) por frame.
- Un frame truncado, un header inválido o UTF-8 inválido producen `IpcError`.
- El servidor responde con el mismo `sequence_id` de la petición.

### Transporte

`clipcore-ipc::transport` (Windows-only, Tokio):

- Pipe por defecto: `\\.\pipe\clipcore-engine`.
- `PipeServer::accept()` crea una instancia nueva y espera conexión; la primera instancia es exclusiva (`first_pipe_instance`), evitando dos motores en el mismo nombre.
- Cada conexión se atiende en su propia tarea y puede intercambiar múltiples peticiones (conexión persistente).
- `PipeClient` permite enviar/recibir o `request()`; `one_shot()` conectar, pedir, leer y cerrar.
- `TransportError::is_disconnect()` distingue cierres normales de errores reales.
- En plataformas no Windows el dashboard compila, pero devuelve error al intentar usar el pipe.

## Motor (`clipcore-engine`)

`EngineService` concentra el estado y la lógica:

- **Buffer:** capacidad `replay_duration_seconds × target_fps`, mínimo 30 paquetes; política FIFO.
- **Ticker:** 30 Hz fijo en la implementación simulada; el PTS se calcula con `target_fps`.
- **Guardado:** `duration_seconds` se limita a `[1, replay_duration_seconds]`; se hace snapshot de `[ahora − N, ahora]`; se escribe el archivo y se inserta metadatos.
- **Reconfiguración:** valida `fps ∈ [1, 240]` y `bitrate ≥ 1000 kbps`; si estaba capturando pasa por `Reconfiguring`.
- **Fuentes:** placeholders (`monitor:0`, `window:desktop`, `application:clipcore`) con la forma final del protocolo hasta que llegue el enumerador WGC.
- **Persistencia:** `clips.db` dentro del directorio de salida.

CLI:

```text
--pipe <NAME>         default \\.\pipe\clipcore-engine
--output-dir <PATH>   default %USERPROFILE%\Videos\ClipCore
--no-autostart        no iniciar captura al arrancar
```

## Formato `.clip` (temporal)

Los clips actuales **no son MP4**. Es un contenedor binario propio, Little Endian:

| Campo | Tipo | Descripción |
|-------|------|-------------|
| Magic | 8 bytes | `CLIPCORE` |
| Versión | `u32` | `1` |
| `packet_count` | `u32` | número de paquetes |
| Por paquete | | |
| `pts` | `u64` | timestamp en nanosegundos |
| `duration_ns` | `u64` | duración del frame |
| `is_keyframe` | `u8` | `0`/`1` |
| `data_len` | `u32` | bytes del paquete |
| `data` | `[u8; data_len]` | bitstream comprimido |

Se sustituirá por un muxer MP4 real en M2/M10. El nombre y la extensión se mantienen estables para no romper la biblioteca.

## Almacenamiento

- Directorio por defecto: `%USERPROFILE%\Videos\ClipCore` (`$HOME/Videos/ClipCore` fuera de Windows).
- Base de datos: `clips.db`.
- Tabla `clips`:

```sql
id TEXT PRIMARY KEY,
start_timestamp INTEGER,
end_timestamp INTEGER,
file_path TEXT,
resolution TEXT,
fps INTEGER,
bitrate_kbps INTEGER,
quality_preset TEXT,
created_at INTEGER
```

`StorageManager` abre una conexión por operación dentro de `spawn_blocking`, así que es seguro usarlo desde el motor y desde la UI. `list_clips()` ordena por `created_at DESC`.

## UI (`clipcore-desktop`)

- **Tauri 2** con HTML/CSS/JS estático (`ui/`), sin Node ni bundler.
- Comandos expuestos al WebView:
  - `engine_status`, `start_replay`, `stop_capture`, `save_replay`
  - `get_config`, `get_sources`, `reconfigure`
  - `list_clips`, `connection_info`, `reveal_clip`
- Cada comando IPC usa `one_shot` con un `sequence_id` atómico.
- Polling de estado cada 1.5 s; biblioteca bajo demanda.
- `Ctrl+Shift+F9` guarda un clip mientras el dashboard tiene el foco (hotkey global pendiente).
- Variables de entorno: `CLIPCORE_PIPE`, `CLIPCORE_DB`.

## Configuración por defecto

| Campo | Valor |
|-------|-------|
| `replay_duration_seconds` | 60 |
| `encoding_resolution` | `1920x1080` |
| `target_fps` | 60 |
| `target_bitrate_kbps` | 16000 |
| `quality_preset` | `Balanced` |

Validación: duración `5..=600` s, FPS `1..=240`, bitrate `≥ 1000` kbps.

## Contratos estables

- Serialización Serde de `MessageType` / `IpcMessage` y framing length-prefixed.
- Nombres de `EngineState` (`as_str()`), usados por la UI.
- Transiciones de `EngineState` (extender, no eliminar).
- `ReplayBuffer::append()` y `snapshot()`.
- `Capture` / `Encoder` / `Muxer` traits.
- `ClipMetadata` y el esquema SQLite.

## Limitaciones actuales

- Captura y codificación simuladas (2 KiB a 30 Hz).
- `.clip` en lugar de MP4.
- `clipcore-capture-win`, `clipcore-encoder-win` y `clipcore-audio` son stubs.
- Fuentes de captura y resolución son placeholders.
- Hotkey solo dentro del WebView.
- El motor no carga configuración desde disco.
- Sin instalador MSI/NSIS.

## Decisiones relacionadas

- `docs/adr/001-encoding-backend.md` — Media Foundation como encoder inicial.
- `docs/adr/006-ui-tauri2.md` — Tauri 2 como framework de UI.
- `docs/adr/007-ipc-named-pipes.md` — Named Pipes + Tokio como transporte IPC.
