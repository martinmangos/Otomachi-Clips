# Architecture — OtomachiClips

**Fecha:** 2026-11-23

**Estado:** M0/M1/M2/M4/M5/M8/M9 completos (M1/M2 con encoder software y muxer MP4). M6 funcional. M3 completo (WASAPI loopback, AAC-LC y pista de audio en el MP4; ADR-011 y ADR-012).

## Procesos

```
┌──────────────────────────┐        Named Pipes (IPC)        ┌──────────────────────────┐
│  otomachi-desktop        │ ◄─────────────────────────────► │  otomachi-engine         │
│  Tauri 2 + WebView2      │                                 │  EngineService           │
│  Dashboard, Library,     │                                 │  Capture → Encode →      │
│  Settings                │                                 │  ReplayBuffer → Storage  │
└──────────────────────────┘                                 └──────────────────────────┘
```

Dos procesos independientes:

- **`otomachi-engine`** — dueño de la captura, el buffer y la persistencia. Sobrevive al cierre de la UI.
- **`otomachi-desktop`** — dashboard Tauri 2. No captura ni escribe clips; solo habla con el motor por IPC y lee metadatos de SQLite.

## Carga de crates

```
otomachi-common        ← tipos base, estado, errores, configuración, performance
otomachi-ipc           ← protocolo Serde + transporte Named Pipe (Windows)
otomachi-capture       ← trait Capture + implementación mock
otomachi-capture-win   ← WGC / DXGI (stub, M1)
otomachi-encoder       ← trait Encoder + implementación mock
otomachi-encoder-win   ← Media Foundation / NVENC / AMF (stub, M2)
otomachi-audio         ← WASAPI loopback y microfono (M3)
otomachi-replay        ← buffer circular + snapshots
otomachi-media         ← muxer MP4 en Rust puro (`mp4.rs`) + Annex-B/avcC (`annexb.rs`); trait `Muxer` (mock)
otomachi-storage       ← SQLite + rutas por defecto
otomachi-performance   ← governor (re-export de common)
otomachi-ui-components ← temas y colores compartidos
otomachi-test-support  ← mocks y fixtures
```

Aplicaciones:

- `otomachi-engine` — binario + librería (`service`, `server`).
- `otomachi-desktop` — binario Tauri 2 + UI estática.

## Reglas de dependencia

- `otomachi-common` → **no depende** de ningún otro crate.
- `otomachi-capture` → no depende de `otomachi-storage`.
- `otomachi-encoder` → no depende de `otomachi-ui-components`.
- `otomachi-replay` → no depende de implementaciones concretas de encoder.
- `otomachi-ipc` → depende de `otomachi-common`; el módulo `transport` es Windows-only.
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
5. `SaveReplay` toma un snapshot de los últimos N segundos, escribe el `.clip` (y en modo real el `.mp4`) y registra los metadatos.

Con M1/M2 integrados (modo por defecto) el origen de los paquetes es `Capture → Encoder → ReplayBuffer`. El contrato IPC no cambia.

## Máquina de estados

`EngineState` (`otomachi-common/src/state.rs`) define transiciones válidas:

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
| `SetSource { source_id }` | `EngineStatusResponse` | `ErrorResponse` |
| `GetActiveSource` | `ActiveSourceResponse { source_id, width, height }` | — |

`EngineStatus` contiene `state`, `fps`, `bitrate_kbps`, `replay_duration_seconds`, `buffer_usage_percent` e `is_recording`.

`SetSource` acepta los ids que devuelve `GetSources` (`monitor:N`, `window:HWND`; en `--simulated`, los placeholders). Si la fuente no es válida o no existe, responde `ErrorResponse` y la fuente anterior sigue activa. `ActiveSourceResponse` informa la resolución del stream codificado (`0x0` hasta el primer frame).

Variantes añadidas al final de `MessageType` en M6 (`SetSource`, `GetActiveSource`, `ActiveSourceResponse`): aditivas, no cambian el JSON de las existentes.

`ErrorResponse { message }` es aditivo: permite reportar errores de dominio sin cerrar la conexión.

### Framing

```
[4 bytes big-endian: longitud del JSON][JSON UTF-8]
```

- Límite duro: **16 MiB** (`MAX_FRAME_LEN`) por frame.
- Un frame truncado, un header inválido o UTF-8 inválido producen `IpcError`.
- El servidor responde con el mismo `sequence_id` de la petición.

### Transporte

`otomachi-ipc::transport` (Windows-only, Tokio):

- Pipe por defecto: `\\.\pipe\otomachi-engine`.
- `PipeServer::accept()` crea una instancia nueva y espera conexión; la primera instancia es exclusiva (`first_pipe_instance`), evitando dos motores en el mismo nombre.
- Cada conexión se atiende en su propia tarea y puede intercambiar múltiples peticiones (conexión persistente).
- `PipeClient` permite enviar/recibir o `request()`; `one_shot()` conectar, pedir, leer y cerrar.
- `TransportError::is_disconnect()` distingue cierres normales de errores reales.
- En plataformas no Windows el dashboard compila, pero devuelve error al intentar usar el pipe.

## Motor (`otomachi-engine`)

`EngineService` concentra el estado y la lógica:

- **Buffer:** capacidad `replay_duration_seconds × target_fps`, mínimo 30 paquetes; política FIFO.
- **Ticker:** 30 Hz fijo en la implementación simulada; el PTS se calcula con `target_fps`.
- **Guardado:** `duration_seconds` se limita a `[1, replay_duration_seconds]`; se hace snapshot de `[ahora − N, ahora]`; se escribe el archivo y se inserta metadatos.
- **Reconfiguración:** valida `fps ∈ [1, 240]` y `bitrate ≥ 1000 kbps`; si estaba capturando pasa por `Reconfiguring`. En modo real reinicia el pipeline con los nuevos valores; si el reinicio falla, se conservan los valores y el estado anteriores.
- **Cambio de fuente:** `set_source()` rechaza ids vacíos y el estado `Failed`; vacía el buffer y actualiza `ipc_config().capture_source_id`.
- **Fuentes:** reales en modo pipeline; placeholders en `--simulated`.
- **Persistencia:** `clips.db` dentro del directorio de salida.

CLI:

```text
--pipe <NAME>         default \\.\pipe\otomachi-engine
--output-dir <PATH>   default %USERPROFILE%\Videos\OtomachiClips
--no-autostart        no iniciar captura al arrancar
--source <SRC>        monitor:N | window:TITULO (default monitor:0)
--simulated           ticker simulado (sin captura/codificacion reales)
--hotkey <COMBO>      hotkey global de guardado (default: Ctrl+Shift+F9, EngineConfig::hotkey_save)
--no-hotkey           desactiva el hotkey global de guardado
--config <PATH>       config.toml (default %APPDATA%\OtomachiClips\config.toml)
--no-audio            no captura audio del sistema (clips solo video)
```

### Pipeline real (`pipeline.rs`)

```text
WgcCapture -> recorte a pares -> MfH264Encoder -> canal (mpsc 512) -> EngineService -> ReplayBuffer
  (hilo dedicado `otomachi-pipeline`, runtime tokio current_thread propio)

WASAPI loopback -> AudioTimeline -> AacEncoder -> mismo canal (generacion del pipeline) -> EngineService -> ReplayBuffer de audio
  (hilo `otomachi-audio-enc`, dentro de la generacion; el silencio rellena los huecos; ADR-012)
```

- El hilo arranca con el proceso y se coordina con el estado del servicio: en `Ready` (o al arrancar con `--no-autostart`), `CaptureRunner::pause()` suspende la captura WGC, la copia D3D11 y la codificación H.264/AAC (0% CPU/GPU en reposo), conservando el buffer acumulado para guardar clips. Al reanudar (`StartReplay`), `CaptureRunner::resume()` reajusta el reloj CFR (`pts = 0`), fuerza un keyframe IDR inmediato en el encoder MFT (`request_keyframe`) y sincroniza el audio WASAPI con el nuevo origen. Se detiene y une en el shutdown (`PipelineHandle::stop`).
- `FramePacer` limita al fps configurado (descarta sobrantes, sin rafagas tras una parada). Si la fuente esta inactiva (WGC solo entrega frames cuando cambia la pantalla) se repite el ultimo frame para mantener CFR y keyframes cada GOP (`gop = fps`).
- Backpressure: canal acotado; si el consumidor va lento el hilo espera y el pool de WGC descarta frames.
- Cambio de resolucion: se drena y recrea el encoder; el servicio vacia el buffer (clip con una sola resolucion).
- Errores fatales -> `PipelineEvent::Fatal` -> `EngineService::fail()` (transicion a `Failed` si la maquina de estados lo permite). Los panics del hilo tambien se convierten en `Fatal`.
- `SetSource` y `Reconfigure` reinician el pipeline a través de `CaptureRunner::restart` (`PipelineRunner` en Windows). La fuente se valida (existencia de monitor/ventana) antes de parar el hilo actual, así que un error deja la captura intacta.
- Cada pipeline tiene una **generación** (`u64`) y sus eventos viajan como `TaggedEvent = (generación, PipelineEvent)`. `forward_events` descarta los eventos de generaciones anteriores **bajo el mismo lock** que usa el servicio, así que un paquete del pipeline anterior nunca llega al buffer nuevo.
- Cambiar fuente, fps o bitrate vacía el buffer: el stream nuevo reinicia sus PTS y puede cambiar de resolución, y un clip no debe mezclar ambos.
- El apagado del proceso llama a `EngineService::shutdown_capture()`, que para y une el hilo.
- `GetSources` devuelve monitores/ventanas reales (`monitor:N`, `window:HWND`) en modo real; en `--simulated`, placeholders.

## Formatos de salida (`.mp4` y `.clip`)

En modo real (WGC + Media Foundation) cada guardado escribe dos ficheros con la misma base `<timestamp>_<nombre>`:

| Fichero | Contenido | Uso |
|---------|-----------|-----|
| `.mp4` | H.264 en MP4 (ISO/IEC 14496-12) | Clip reproducible (VLC, ffplay, navegadores). **Es el `file_path` de los metadatos y el `path` de `ReplaySaved`.** |
| `.clip` | Contenedor binario propio v2 (abajo) | Paquetes con PTS, duración y keyframe; copia fiel del snapshot. |

En `--simulated` solo se escribe `.clip`: los paquetes simulados no son H.264 decodificable.

### MP4 (`otomachi-media::mp4::Mp4Writer`)

Muxer en Rust puro, sin Media Foundation, escrito en una sola pasada (ADR-010):

```text
ftyp   major "isom", compatible isom / iso2 / avc1 / mp41
mdat   cabecera de 16 bytes con largesize (se parchea al cerrar); muestras AVCC contiguas
moov   mvhd (timescale 1000)
       trak: tkhd · mdia: mdhd (timescale 90000) · hdlr "vide" · minf: vmhd · dinf/dref/url · stbl
       stbl: stsd(avc1 + avcC) · stts · stss · stsc · stsz · stco (co64 si offsets > 4 GiB)
```

- **Muestras:** Annex-B → AVCC (prefijo de longitud de 4 bytes). SPS, PPS y AUD se quitan de las muestras.
- **avcC:** profile, compatibility y level copiados del SPS; para perfiles High se añade la extensión de croma y profundidad (parseada del SPS).
- **Tiempo:** `stts` sale de las diferencias de PTS (la línea temporal empieza en 0); el último paquete usa su duración. Defensa: todo delta es ≥ 1 tick de 90 kHz; si dos PTS colisionan tras redondear (o son iguales), el dts almacenado de la muestra se empuja 1 tick, de modo que los dts del fichero son estrictamente crecientes.
- **Chunks:** uno por GOP, siempre empezando en keyframe.
- **Pista de audio (ADR-012, opcional):** segunda `trak` con `soun`, `smhd`, `mp4a` + `esds` (AudioSpecificConfig de AAC-LC), `mdhd` con timescale = sample rate y sin `stss` (todas las tramas son sync). Las tramas se acumulan y se escriben como un chunk justo antes del siguiente keyframe de vídeo (y en `finish`), de modo que cada GOP de vídeo va seguido del audio de su mismo intervalo. El origen es la primera muestra de vídeo: el audio debe tener `pts >= ese origen`. Sin pista, el fichero es idéntico al de solo vídeo.
- **Restricciones:** sin B-frames (no hay `ctts`; el muxer exige PTS no decrecientes); primera muestra keyframe; `moov` al final (sin faststart).
- **Errores:** si la escritura falla, el `.mp4` parcial se borra.

### `.clip` (version 2)

Contenedor binario propio, Little Endian:

| Campo | Tipo | Descripcion |
|-------|------|-------------|
| Magic | 8 bytes | `CLIPCORE` (legacy name kept on purpose) |
| Version | `u32` | `2` |
| `packet_count` | `u32` | numero de paquetes |
| `codec_config_len` | `u32` | bytes de configuracion del codec (0 si no hay) |
| `codec_config` | `[u8; codec_config_len]` | SPS/PPS Annex-B (`MF_MT_MPEG_SEQUENCE_HEADER`) |
| Por paquete | | |
| `pts` | `i64` | timestamp en nanosegundos (ADR-008) |
| `duration_ns` | `u64` | duracion del frame |
| `is_keyframe` | `u8` | `0`/`1` |
| `data_len` | `u32` | bytes del paquete |
| `data` | `[u8; data_len]` | bitstream H.264 Annex-B (en modo simulado, datos de relleno) |

Cambios respecto a v1: version `2` y el bloque `[u32 len][codec_config]` justo tras el header. El primer paquete siempre es keyframe (el guardado recorta el snapshot hasta el primer keyframe, ADR-008).

Hasta M2 (inclusive) el modo real escribía además un `.h264` Annex-B. Se ha retirado: el `.mp4` lo sustituye (ADR-010). Los clips `.h264` antiguos siguen siendo borrables (ver "Borrado" más abajo).

## Borrado de clips

`StorageManager::delete_clip_and_files(id)` (`otomachi-storage`) borra el clip completo:

- Ficheros: el `file_path` del clip y sus hermanos con el mismo nombre base y extensión `.mp4`, `.clip` o `.h264`. Los que no existen no son error.
- Fila: se borra `clips` al final; si un fichero existe pero no se puede borrar (p. ej. abierto), se devuelve error y la fila se conserva para reintentar.
- Límite de seguridad: solo se borran ficheros que resuelven dentro del **directorio de clips**, que es el directorio que contiene `clips.db`. Rutas absolutas o relativas (`..`) que salgan de ese directorio se respetan: no se borran y aparecen en `RemovedClipFiles::skipped_outside`. La base de datos nunca es candidata (no tiene extensión de clip).
- `delete_clip(id)` sigue existiendo y borra solo la fila (API de bajo nivel).

## Timestamps (pipeline real)

**Decisión: el stream es CFR.** Cada frame que entra al encoder recibe `pts = slot * 1e9 / fps` (ns, `CfrClock` en `pipeline.rs`), donde `slot` es la posición de la rejilla más cercana al instante real de captura, forzada a ser estrictamente mayor que la anterior. La duración es un intervalo (`1e9/fps`). Solo un parón real deja un hueco, siempre de frames enteros. El `FramePacer` y la repetición del último frame con fuente inactiva ya mantenían el ritmo medio; `CfrClock` elimina el jitter.

Causa del bug original (medida, release 1920x1080, 60 fps): los PTS eran los instantes reales de WGC (el pacer acepta frames hasta medio intervalo antes), así que los deltas de `stts` iban de ~595 a ~2414 ticks de 90 kHz (CFR sería 1500). `ffprobe` daba `r_frame_rate=120/1`, `avg_frame_rate=630000/10529` y el muxer null de ffmpeg emitía 39 avisos "non monotonically increasing dts" porque, al cuantizar a su rejilla, dos muestras caían en el mismo dts. Los PTS que devuelve el MFT async coinciden con los de entrada (SampleTime en unidades de 100 ns, ±100 ns), por lo que no eran la causa.

Después: `avg_frame_rate=60/1`, `r_frame_rate=60/1`, 280 frames en 4.667 s, 0 avisos.

### Audio (ADR-012)

El audio tiene **su propio reloj de captura** (QPC) y se lleva al **mismo origen** que el vídeo, de modo que las dos pistas comparten un único eje en nanosegundos:

- **Origen del vídeo:** el `Instant` de WGC del primer frame aceptado (`t0`). El vídeo se mide como `pts = slot · 1e9 / fps` desde ese origen (CFR, arriba).
- **Origen en QPC:** en ese mismo instante se calcula `origen_qpc = QPC_ahora − (Instant::now() − t0)`, con `otomachi_audio::qpc_now_ns()`. Es el reloj de `AudioChunk::pts_ns` (WASAPI da la posición QPC en unidades de 100 ns, que se pasan a ns).
- **Conversión:** cada chunk se traduce a `pts_video = pts_qpc − origen_qpc`. El hilo de audio no empieza hasta que el origen existe, así que nada se captura antes del origen. Los chunks anteriores se recortan (solapamiento).
- **Codificación:** el encoder AAC no usa los timestamps del MFT. Cuenta muestras: la trama `k` empieza en `base + k·1024` muestras (`base` = inicio del timeline, 0). Para ello el timeline (`AudioTimeline`) entrega entrada contigua.
- **Huecos y silencio:** un bloque que llega más de 1024 muestras (~21 ms) después de la posición recibe silencio por la diferencia. Un retraso menor se tolera y se corrige cuando supera ese umbral, así el desfase está acotado. Mientras el loopback no entrega nada (timeout de 50 ms), el timeline se rellena con silencio hasta `ahora − 50 ms`. Así la pista sigue al vídeo también con el sistema en silencio.
- **Retardo:** el primer frame AAC corresponde al inicio del timeline; el decodificador añade ~1024 muestras de retardo, sin compensar (no hay `edts`).
- **Recorte del clip:** el audio se selecciona **por pts** en `[pts del primer keyframe, pts del último + duración)`, no por hora de llegada (las ráfagas de chunks y el silencio no permiten usar la hora de llegada). Así ambas pistas empiezan en el mismo instante.

Medido con los tests reales: `h264 + aac` en un MP4 de 3 s, desfase A/V de 8 ms (muxado con encoders MF reales) y 11 ms (engine completo con WGC y loopback).

## Almacenamiento

- Directorio por defecto: `%USERPROFILE%\Videos\OtomachiClips` (`$HOME/Videos/OtomachiClips` fuera de Windows).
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

## UI (`otomachi-desktop`)

- **Tauri 2** con HTML/CSS/JS estático (`ui/`), sin Node ni bundler.
- Comandos expuestos al WebView:
  - `engine_status`, `start_replay`, `stop_capture`, `save_replay`
  - `get_config`, `get_sources`, `reconfigure`
  - `set_source`, `get_active_source`, `open_clips_dir`
  - `list_clips`, `connection_info`, `reveal_clip`
  - `delete_clip { id }` → `{ removed_files, skipped_files }`. Borrado completo (ver "Borrado de clips"); funciona con el motor apagado porque solo toca SQLite y la carpeta de clips.
  - `clip_file_info { id }` → `{ size_bytes }`. Solo lee ficheros dentro de la carpeta de clips.
- Biblioteca: clic en un clip abre el reproductor (modal). Un `<video controls>` reproduce el `.mp4` por el protocolo de assets de Tauri (`convertFileSrc`). Muestra duración (del vídeo), resolución (del vídeo), FPS (valor configurado, no medido), tamaño y fecha. Los clips `.clip` antiguos muestran "formato antiguo, no reproducible". Desde el modal se puede mostrar en carpeta o borrar.
- Borrado con confirmación propia en HTML (no `confirm()`). Antes de borrar se libera el `<video>` para soltar el fichero, que Windows bloquea mientras está abierto.
- Asset protocol (`tauri.conf.json` → `app.security.assetProtocol`): habilitado, con scope estático `$VIDEO/OtomachiClips/**`. Además, `setup` concede acceso recursivo al directorio que contiene la BD (`OTOMACHI_DB` o el `--output-dir` del motor), así que funciona con carpetas no por defecto. Requiere la feature `protocol-asset` de `tauri`. El protocolo sirve peticiones `Range`, necesarias para hacer seek.
- Settings: la lista de fuentes es seleccionable ("Usar esta fuente"); la activa aparece marcada y el dashboard muestra su resolución.
- Cada comando IPC usa `one_shot` con un `sequence_id` atómico.
- Polling de estado cada 1.5 s; biblioteca bajo demanda.
- Hotkey global `Ctrl+Shift+F9` en el engine (`RegisterHotKey`, ADR-013): guarda un clip sin dashboard y con el juego enfocado. El dashboard no tiene atajo propio.
- Variables de entorno: `OTOMACHI_PIPE`, `OTOMACHI_DB`.

## Configuración persistente

Archivo: `%APPDATA%\OtomachiClips\config.toml` (`--config <PATH>` lo sustituye). Prioridad: CLI > archivo > valores por defecto. Detalle en ADR-014.

- Sin archivo: valores por defecto y nada se escribe; el archivo aparece en el primer cambio por IPC (`Reconfigure`, `SetSource`).
- Guardado: tras una respuesta OK, con escritura atómica (`config.toml.tmp` + rename). Un fallo al guardar registra un WARN y no afecta a la petición.
- Archivo corrupto o inválido (TOML, UTF-8, validación): se renombra a `config.toml.bak` y se usan valores por defecto.
- Campos omitidos toman su valor por defecto. `performance_governor` no se persiste (estado de ejecución).
- Campos: los de `EngineConfig` más `capture_source_id`, `audio_enabled` y `output_dir` (opcional).

Ejemplo real tras `Reconfigure` 30/9000 y `SetSource window:desktop`:

```toml
# OtomachiClips engine configuration.
# Written by otomachi-engine when settings change over IPC; comments are not kept.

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

- Encoder H.264 **software** (MFT sincrono de Microsoft); el camino hardware async (NVENC/AMF/QuickSync) esta pendiente.
- Conversion BGRA->NV12 en CPU; la captura WGC copia a RAM (sin zero-copy GPU).
- MP4 sin B-frames (`ctts`), sin `edts` y con `moov` al final (no faststart).
- Audio: sin audio por proceso ni micrófono como pista; sin reconexión si el dispositivo desaparece (la pista termina antes que el vídeo); el encoder AAC añade ~21 ms de retardo sin compensar (el MP4 no tiene `edts`); el `.clip` no contiene audio.
- Fuentes de tipo `application` no soportadas por WGC todavia.
- El pipeline sigue activo en `Ready` (consume CPU/GPU sin grabar al buffer).
- Cambiar de fuente o de ajustes descarta el buffer; no hay transición suave entre fuentes.
- Si la ventana elegida se cierra, WGC deja de entregar frames y el pipeline repite el último; no hay cambio automático a otra fuente ni aviso a la UI.
- Sin instalador MSI/NSIS.

## Decisiones relacionadas

- `docs/adr/001-encoding-backend.md` — Media Foundation como encoder inicial.
- `docs/adr/006-ui-tauri2.md` — Tauri 2 como framework de UI.
- `docs/adr/007-ipc-named-pipes.md` — Named Pipes + Tokio como transporte IPC.
- `docs/adr/011-audio-wasapi.md` - captura WASAPI loopback (M3).
- `docs/adr/012-audio-aac-mux.md` - AAC-LC y pista de audio en el MP4 (M3).
- `docs/adr/010-mp4-muxer.md` — Muxer MP4 propio en Rust puro; `.mp4` como salida reproducible.
- `docs/adr/013-global-hotkey.md` — Hotkey global de guardado en el engine (`RegisterHotKey`).
- `docs/adr/014-persistent-config.md` — Configuración persistente del engine en TOML.
