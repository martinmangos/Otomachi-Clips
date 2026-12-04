# OtomachiClips — Project State

**Última actualización:** 2026-11-27

**Plataforma de desarrollo:** Windows (Rust 1.100.0, MSVC, VS Build Tools 2022, RTX 3060, SDK .NET 10.0.404)

## Tauri retirado (2026-11-27)

El dashboard WinUI 3 (ADR-029) sustituye a Tauri. Se borraron `apps/otomachi-desktop/` y el crate
`otomachi-ui-components` (solo lo usaba la UI antigua), además de `scripts/build-installer.ps1` y
`scripts/build-portable.ps1`; el instalador/portable es `scripts/build-winui-installer.ps1`.
Las voces compartidas viven en `assets/sounds/`. El código recuperable queda en el tag local
`tauri-final` (no subido). Paridad y comprobación manual: `docs/winui-parity.md` y
`docs/winui-manual-checklist.md`. Las entradas históricas de abajo se conservan tal cual.

| Hito | Estado | Notas |
|------|--------|-------|
| M0 — Investigación y arquitectura | ✅ Completo | Workspace, docs y contratos base. |
| M1 — Captura real de video | 🟡 Integrado | WGC monitor/ventana en `otomachi-capture-win`, integrado en el engine (hilo dedicado). DXGI Desktop Duplication para monitores en Windows 10 sin `IsBorderRequired` (ADR-031). `WgcCapture::stop` cierra la sesión en un único hilo `wgc-closer` (antes un hilo por parada) y el pipeline detiene la captura antes de soltar el encoder. Pendiente: captura por aplicación. |
| M2 — Codificación H.264 | ✅ Integrado + MP4 | `MfVideoEncoder` (Media Foundation): MFT hardware **asíncrono** (NVENC/AMF/QuickSync; `MF_TRANSFORM_ASYNC_UNLOCK` + `IMFMediaEventGenerator`, plazo de 5 s) con enumeración por fabricante (`VEN_10DE`/`1002`/`8086`) y vuelta al MFT software si el hardware falla; contrato ADR-008 y muxer MP4 propio (`otomachi-media`, ADR-010). Ruta GPU (ADR-026 paso 5): con MFT hardware, BGRA a NV12 y escalado en `ID3D11VideoProcessor` y entrega por `IMFDXGIDeviceManager` + `MFCreateDXGISurfaceBuffer` (CPU del engine de ~40 % a ~5 % de un núcleo en 1080p60); MFT software con device convierte también en GPU y lee solo NV12 a CPU (1,5 B/px), sin device o en fallos usa la ruta CPU completa. Pendiente: verificar AMD/Intel (ruta GPU solo probada en NVIDIA) y el camino AV1. ADR-017: el encoder activo (nombre + hardware/CPU) se expone en `EngineStatus` y el engine falla en vez de caer en software salvo `allow_software_encoder` / `--allow-software-encoder`. |
| M3 — Audio WASAPI | ✅ Completo | `otomachi-audio`: loopback, micrófono y dispositivo por id, modo compartido, f32 (ADR-011). AAC-LC en `AacEncoder` (MF), pista `soun` en el MP4 e integración en el engine con silencio de huecos y `--no-audio` (ADR-012). Pendiente: audio por proceso y reconexión de dispositivo. |
| M4 — Replay buffer | ✅ Completo | Buffer circular, índice temporal, evicción FIFO/edad, snapshots. 11 tests. |
| M5 — Engine persistente e IPC | ✅ Completo | Protocolo Serde, framing, transporte Named Pipe async, servidor de engine y cliente. Tests unitarios + E2E. |
| M6 — UI | 🟡 Funcional | Dashboard WinUI 3 (ADR-029) conectado por Named Pipe: estado, buffer, guardado, biblioteca, ajustes y fuentes reales (monitores/ventanas). Selector de fuente que reinicia el pipeline (`SetSource`) y reinicio con `Reconfigure`. Reproductor de clips en la biblioteca. Pendiente: miniaturas. |
| M7 — Compatibilidad multi-GPU | ⬜ Pendiente | |
| M8 — Performance Governor | ❌ Eliminado | Código muerto (`allowed_growth` sin llamadores), borrado el 2026-11-27; sin cambio de comportamiento. |
| M9 — Biblioteca y almacenamiento | ✅ Completo | SQLite (`clips.db`), guardado de `.clip`/`.mp4`, listado, borrado completo (fila + ficheros, restringido a la carpeta de clips) y consulta por id. |
| M10 — Calidad de producto | 🟡 Parcial | Hotkey global de guardado (ADR-013), configuración TOML persistente (ADR-014), instalador NSIS (ADR-015), autoarranque en registro HKCU y pausa de captura en `Ready` hechos. Bandeja del sistema y parada del motor desde la UI hechas (ADR-019). Pendiente: firma de código, auto-update, telemetría local. |

## Completado en la sesión de Windows (2026-11-23)

- Rust 1.100.0 instalado y validado en Windows (`x86_64-pc-windows-msvc`).
- `cargo check --workspace` y `cargo test --workspace` sin errores ni warnings.
- **73 tests pasan** (antes solo 32: `otomachi-common/src/tests.rs` no estaba enlazado).
- Workspace normalizado: todos los crates heredan `version/edition/rust-version/license/authors`; ya no hay crates en `0.0.0`.
- Eliminado el workaround `patch-windows-future-0.2.1`: `windows-future 0.2.1` de crates.io compila correctamente en Windows.
- Implementado `otomachi-ipc::transport`:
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
- Añadido binario `otomachi-engine` con servidor IPC, ticker, logging y cierre con Ctrl+C.
- Sustituido el stub de `otomachi-desktop` por una app **Tauri 2** real:
  - Dashboard, biblioteca, ajustes y fuentes.
  - Polling de estado cada 1.5 s, barra de buffer, guardado rápido y atajo interno `Ctrl+Shift+F9`.
  - Icono propio, `tauri.conf.json`, capabilities y UI vanilla (sin Node).
- Tests de integración nuevos:
  - `otomachi-ipc/tests/pipe_roundtrip.rs` — Named Pipe real.
  - `otomachi-engine/tests/ipc_server.rs` — engine + pipe + guardado de archivo.
- Repositorio limpio: `target/` deja de estar trackeado; `Cargo.lock` se mantiene versionado.

## M6 — Selector de fuente y reinicio del pipeline (2026-11-23)

- IPC aditivo (al final de `MessageType`): `SetSource { source_id }` → `EngineStatusResponse` / `ErrorResponse`; `GetActiveSource` → `ActiveSourceResponse { source_id, width, height }`. Helpers `set_source_request` y `get_active_source_request`.
- Engine:
  - `CaptureRunner` (trait) y `PipelineRunner` (WGC + MF en Windows); eventos etiquetados por generación y `forward_events` que descarta los obsoletos (ADR-009).
  - `SetSource` valida y reinicia el pipeline; en `--simulated` solo valida el id contra los placeholders.
  - `Reconfigure` reinicia el pipeline en modo real (antes no lo hacía).
  - Cambiar de fuente o de ajustes vacía el buffer.
  - Apagado ordenado: `shutdown_capture()` para y une el hilo.
- Desktop: comandos `set_source`, `get_active_source`, `open_clips_dir`; lista de fuentes seleccionable ("Usar esta fuente") con la activa marcada; resolución activa en el dashboard; botón "Abrir carpeta de clips" en la biblioteca.
- Tests nuevos:
  - `otomachi-ipc`: roundtrip de `SetSource`, `GetActiveSource`, `ActiveSourceResponse` a través del framing; compatibilidad del JSON previo; rechazo de tipos desconocidos (+5).
  - `otomachi-engine` unitarios: cambio de fuente en simulado, reinicio real con rechazo que conserva la fuente anterior, `Reconfigure` que reinicia y conserva el estado si falla, rechazo tras `Failed`, resolución activa y vaciado, descarte de eventos de generaciones anteriores (+6).
  - `tests/ipc_source.rs`: E2E simulado por Named Pipe (`SetSource`, `GetConfig`, `GetActiveSource`, error por id desconocido).
  - `tests/source_switch_real.rs`: captura real `monitor:0` → ventana de `GetSources` → clip guardado (skip con motivo si no hay WGC, ventana o frames).
- `cargo test --workspace`: **106 tests pasan, 0 fallos** (incluye Named Pipe y WGC/MF reales).

## Pruebas ejecutadas

```
cargo test --workspace
```

| Crate / target | Tests |
|----------------|-------|
| otomachi-common | 38 |
| otomachi-replay | 11 |
| otomachi-ipc (unit) | 10 |
| otomachi-ipc (pipe_roundtrip) | 1 |
| otomachi-engine (unit + service + pipeline) | 15 |
| otomachi-engine (ipc_server E2E) | 1 |
| otomachi-engine (pipeline_real, captura real) | 1 |
| otomachi-storage | 10 |
| otomachi-capture | 1 |
| otomachi-encoder | 2 |
| otomachi-encoder-win | 5 |
| otomachi-media (unit) | 22 |
| otomachi-media (mp4_real_h264, ffprobe) | 1 |
| otomachi-audio (unit + wasapi) | 14 |
| otomachi-ui-components | 2 |
| otomachi-test-support | 1 |

Tabla parcial; el total actual tras fusionar M1, M2-MP4, M3 y M6 se indica en "Pruebas ejecutadas (tras la integración)".

También validado:

- `cargo check --workspace --all-targets` → sin warnings.
- `cargo build --release -p otomachi-engine -p otomachi-desktop` → `Finished release profile in 2m 02s`.
  - `target/release/otomachi-engine.exe` (3.8 MB)
  - `target/release/otomachi-desktop.exe` (10.9 MB)

## Integración M1 + M2 en el engine (2026-11-23)

- `apps/otomachi-engine/src/pipeline.rs`: `WgcCapture` → recorte a pares → `MfH264Encoder` → canal → `EngineService`, en un hilo dedicado. CLI nuevo: `--source <monitor:N|window:TITULO>` y `--simulated`.
- `EngineService::handle_pipeline_event` (paquetes solo si `is_recording()`), `fail()` → `Failed`, `GetSources` real, resolución real en `ClipMetadata`.
- Guardado: snapshot recortado al primer keyframe (ADR-008), `.clip` **v2** (bloque `codec_config`) y `.h264` Annex-B reproducible (ver `docs/ARCHITECTURE.md`).
- `otomachi-capture-win::HighResTimer` (`timeBeginPeriod(1)`) para sostener 60 fps con polling.
- Medición (release, 1920x1080, RTX 3060 / pantalla 143 Hz, escritorio mayormente estático, objetivo 60 fps / 16 Mbps): ~57 frames/s codificados (CFR, repitiendo el último frame con fuente inactiva), ~20 frames reales/s entregados por WGC, 0 encodes lentos; bitrate real ~1.9 Mbps por el contenido casi estático.

## Audio WASAPI, parte 1 (2026-11-23)

- `otomachi-audio` (Windows-only, ADR-011):
  - `list_devices(DeviceKind::{Render, Capture})`: id, nombre amigable y marca de predeterminado.
  - `AudioCapture::start(AudioSource::{SystemLoopback, Microphone, Device(id)})` → `(captura, Receiver<AudioChunk>)`.
  - Modo compartido, pedido f32 48 kHz estéreo con conversión automática; si el dispositivo lo rechaza, formato del mix convertido a f32 en CPU.
  - Hilo propio con modo evento; `stop()` y `Drop` lo detienen y lo unen.
  - `pts_ns` desde la posición QPC de `GetBuffer` (dominio QPC).
- Verificado en esta máquina: 2 dispositivos de salida y 1 de captura detectados; loopback con un sonido reproducido entregó audio no silencioso (pico ≈ 0.25); el micrófono entregó ~48 chunks en 0.5 s.
- El loopback sin sonido no entrega paquetes (esperado); el crate no sintetiza silencio.

## Pruebas ejecutadas (tras la integración)

`cargo test --workspace` → **107 tests**, 0 fallos (incluye `otomachi-audio` 14, `otomachi-encoder-win` 5, `otomachi-engine` 14 unit + `ipc_server` + `pipeline_real` con captura real).

## Audio AAC y pista en el MP4 (M3, 2026-11-23)

- `otomachi-encoder-win::AacEncoder` (`aac.rs`, ADR-012): MFT "AAC Encoder" síncrono, entrada f32 (o i16 si el MFT no la acepta), salida AAC-LC crudo a 160 kbit/s. Timestamps por conteo de muestras. ASC desde `MF_MT_USER_DATA` (tras el prefijo de 12 bytes); `0x11 0x90` en 48 kHz estéreo.
- `otomachi-encoder::EncodedAudioPacket` (contrato compartido).
- `otomachi-media::Mp4Writer`: `add_audio_track` / `write_audio_sample`. Pista `soun` (`smhd`, `mp4a` + `esds`, timescale = sample rate, sin `stss`). Chunks de audio intercalados por GOP. Sin pista, el MP4 es el mismo de antes.
- Engine: `otomachi-audio::qpc_now_ns()` y origen común (primer frame de vídeo en QPC). `apps/otomachi-engine/src/audio.rs`: `AudioTimeline` (silencio para huecos > 1 frame AAC, recorte de solapamiento, relleno con silencio mientras el loopback está inactivo) y worker del hilo de audio. Eventos `PipelineEvent::AudioStream` / `Audio` con la generación del pipeline. Recorte del audio del clip por pts. `--no-audio` desactiva la captura.
- Fallos de audio no fatales: `warn` y clips solo vídeo.

Verificación:

- `cargo fmt --all` y `cargo check --workspace --all-targets`: sin warnings.
- `cargo test --workspace`: **186 passed, 0 failed, 3 ignored** (benchmarks). Frente a los 163 previos hay 23 tests nuevos: `aac` (6), `mp4` (6), `audio.rs` (7), `service` (2), `mp4_real_av` (1), `av_real` (1).
- ffprobe, muxado con MFT reales (`mp4_real_av`, 3 s):
  ```
  stream|codec_name=h264|codec_type=video
  stream|codec_name=aac|codec_type=audio|sample_rate=48000|channels=2
  ```
  Duraciones: vídeo 3.000 s, audio 3.008 s, desfase 8.0 ms. Audio decodificado RMS 0.352 (seno de amplitud 0.5). `ffmpeg -v error -i x.mp4 -f null -` sin salida.
- ffprobe, engine completo con WGC + loopback + AAC (`av_real`, 3 s): `h264` + `aac 48000 2ch`; vídeo 2.783 s, audio 2.795 s, **desfase 11.3 ms**. 29 paquetes de vídeo y 133 de audio. ffmpeg sin errores.

Limitaciones de esta verificación:

- El test real no reproduce sonido: el audio del engine es silencio de relleno. La captura de contenido audible por loopback ya se verificó en M3 parte 1; aquí no se comprobó que el AAC del engine contenga ese audio.
- El vídeo del engine entregó ~10 fps en el test (software H.264 a 1080p, mismo comportamiento que `pipeline_real`); no es un fallo de este cambio.

## Contratos actualizados

- `EngineState`: se añadió la transición **`Capturing → Ready`** (stop replay), ya documentada en `ARCHITECTURE.md`. Es una extensión compatible: no elimina transiciones existentes.
- `EngineState::as_str()`: nombre estable para IPC/UI.
- `otomachi-ipc::MessageType::ErrorResponse { message }`: variante aditiva para reportar errores.
- `otomachi-ipc::transport`: API nueva (Windows-only).
- `ReplayBuffer`: `Timestamp::from_nanos()` y `saturating_sub()` (aditivo).

## Muxer MP4 (M2, 2026-11-23)

- `otomachi-media::mp4::Mp4Writer`: MP4 H.264 en Rust puro, escritura en una pasada (`ftyp`, `mdat` largesize, `moov` con `mvhd/tkhd/mdhd(90 kHz)/hdlr/vmhd/dinf/stbl`; `stsd(avc1+avcC)`, `stts`, `stss`, `stsc`, `stsz`, `stco`/`co64`).
- `otomachi-media::annexb`: split Annex-B, conversión a AVCC (quita SPS/PPS/AUD), `avcC` desde el SPS (profile/compat/level + extensión High).
- Engine (modo real): `<base>.clip` **y** `<base>.mp4`; `file_path` y `ReplaySaved.path` apuntan al `.mp4`. Se retira el `.h264`. Modo `--simulated` sin cambios (solo `.clip`). ADR-010.
- Validación real: `mp4_real_h264` (encoder MF, 640x360, 60 frames) → `ffprobe -v error -show_entries stream=codec_name,width,height,nb_frames -of compact` = `stream|codec_name=h264|width=640|height=360|nb_frames=60`; `ffmpeg -v error -i x.mp4 -f null -` sin errores.
- Captura real WGC 1920x1080 → `.mp4` del engine: `ffprobe` = h264, Main, 1920x1080; `ffmpeg` sin errores.

## Fix: timestamps CFR y dts monótonos (2026-11-23)

`cargo test --workspace` → **163 tests**, 0 fallos, sin warnings (157 + 6 nuevos).

Bugs resueltos:

- **dts no monótonos en el MP4 real** (39 avisos de ffmpeg, `avg_frame_rate=630000/10529`): PTS con jitter de captura. Ahora el pipeline asigna PTS CFR (`CfrClock`) y el MP4 sale con `avg_frame_rate=60/1` y 0 avisos. Detalle en `ARCHITECTURE.md` ("Timestamps"); nota en ADR-008.
- `Mp4Writer`: los deltas de `stts` son siempre ≥ 1 y los dts almacenados estrictamente crecientes aunque dos PTS colisionen (test nuevo).
- `pipeline_real.rs` valida con `ffmpeg -v error` (si está en PATH) que no hay ninguna salida de error.
- Pipeline: `WgcCapture::recycle_buffer()` devuelve el buffer del frame anterior ya codificado (menos alocaciones de ~8 MB por frame).
- `Timestamp::from_instant` sumaba el tiempo transcurrido en vez de restarlo (los instantes pasados quedaban en el futuro); corregido, con tests.
- `ReplayBuffer` (FIFO), con el buffer lleno: `evict()` borraba el paquete más **nuevo** (`head-1`) y `append` sobrescribía el más antiguo, dejando un hueco por cada append. Los snapshots perdían ~la mitad de los paquetes y el clip salía con muy pocas muestras. Corregido (se evicta `head`); test de wraparound sin huecos. Esta es la explicación de los clips con pocas muestras (18 paquetes → 4).
- Además, es comportamiento esperado que un clip se recorte hasta el primer IDR (GOP de 1 s): si la captura empezó a mitad de GOP, los paquetes anteriores se descartan (ADR-008).

## M10 — Hotkey global de guardado (2026-11-23)

- `apps/otomachi-engine/src/hotkey.rs` (Windows): `RegisterHotKey` en un hilo dedicado con su propia cola de mensajes. El motor guarda el replay sin dashboard y con el juego enfocado (ADR-013).
- Combinación: `EngineConfig::hotkey_save` (por defecto `Ctrl+Shift+F9`); CLI `--hotkey <COMBO>` y `--no-hotkey`.
- Parser puro `parse_combo` (modificadores sin repetir, al menos uno, una tecla `A`-`Z` / `0`-`9` / `F1`-`F24`) y `Debouncer` de 1 s.
- Registro fallido (combinación ocupada o sintaxis inválida): `warn!` con el motivo; el motor sigue sin hotkey.
- Eliminado el atajo interno del dashboard para que una pulsación no guarde dos veces. Sin cambios de protocolo IPC.
- Tests nuevos (+10 en `otomachi-engine`): parser (válidos, mayúsculas y espacios, inválidos), debounce, registro real de `Ctrl+Alt+Shift+F24` con `WM_HOTKEY` simulado por `PostThreadMessageW`, y registro duplicado con error controlado.
- Pendiente: validar a mano con un juego en pantalla completa exclusiva.
## M10 — Configuración persistente (2026-11-23)

- `otomachi-common::config`: `EngineConfig` se guarda y carga como TOML (`load_or_default`, `save`, `LoadOutcome`). `performance_governor` se eliminó el 2026-11-27 (estado de ejecución sin efecto). Campos aditivos: `capture_source_id`, `audio_enabled`, `output_dir`. La validación exige una fuente no vacía.
- Carga: archivo ausente → valores por defecto (no se crea nada). Archivo inválido → se renombra a `config.toml.bak`, WARN y valores por defecto.
- Guardado: tras `Reconfigure` o `SetSource` con respuesta OK (`EngineService::persist_config`). Escritura atómica (`.tmp` + rename). Un fallo registra WARN y no afecta a la petición.
- Ruta: `%APPDATA%\OtomachiClips\config.toml` (`otomachi_storage::default_config_path`), CLI `--config`. Prioridad: CLI > archivo > valores por defecto. El dashboard muestra la ruta en Ajustes (`connection_info`; `OTOMACHI_CONFIG` si el motor usa `--config`).
- Contrato IPC sin cambios (ADR-014).
- Verificado con el binario real por Named Pipe: `Reconfigure` 30/9000 y `SetSource window:desktop` se persisten; `fps=0` se rechaza sin tocar el archivo; un TOML corrupto pasa a `.bak` y el motor arranca; tras reiniciar arranca con los valores guardados.
- Tests nuevos (18): `otomachi-common` 13 (roundtrip, campos omitidos, corrupto → `.bak`, validación, guardado atómico, fallo al guardar que conserva el archivo), `otomachi-storage` 1, `otomachi-engine` 3 unitarios y `tests/config_persist.rs` 1 (E2E por Named Pipe: cambios → archivo → segundo arranque).
- `cargo test --workspace`: **181 tests**, 0 fallos (3 ignorados ya existentes).
## M6/M9 — Reproductor y borrado completo (2026-11-23)

- **Storage** (`otomachi-storage`):
  - `StorageManager::delete_clip_and_files(id)` → `RemovedClipFiles { removed, skipped_outside }`. Borra la fila y los ficheros `file_path` + hermanos `.mp4` / `.clip` / `.h264` con el mismo nombre base. Ficheros inexistentes no son error. Solo toca ficheros que resuelven dentro de la carpeta de clips (el directorio de `clips.db`); lo que sale de ahí se respeta y se reporta. Si un fichero no se puede borrar, devuelve error y conserva la fila.
  - `get_clip(id)`, `resolve_clip_file(path)` y `clip_dir()`.
  - `delete_clip(id)` se mantiene como borrado de fila (bajo nivel).
- **Desktop**:
  - Comandos `delete_clip { id }` y `clip_file_info { id }`.
  - Reproductor modal con `<video controls>` por el asset protocol (`convertFileSrc`). Muestra duración, resolución, FPS (configurado), tamaño y fecha. Los `.clip` antiguos muestran "formato antiguo, no reproducible".
  - Borrado con diálogo de confirmación propio en HTML. Desde el reproductor se libera el `<video>` antes de borrar.
  - `tauri.conf.json`: `app.security.assetProtocol` habilitado con scope `$VIDEO/OtomachiClips/**`; `setup` añade el directorio de la BD. Feature `protocol-asset` en `tauri`.
  - Miniaturas: no implementadas (opcional; evitado para no abrir un decodificador por clip).
- **Tests:** `otomachi-storage` 1 → 10 (+9: borrado completo, `.clip` suelto, ficheros ausentes, rutas fuera de la carpeta incluida la relativa `..`, la BD y extensiones ajenas nunca se tocan, id desconocido, `get_clip`, `resolve_clip_file`, `clip_dir`).
- **Verificado en la app real** (build debug, BD y carpeta temporales, WebView2 con depuración remota): el clip MP4 carga con `readyState` 4, duración 4.6 s, 1920×1080, sin error; seek a 1.5 s funciona (rangos HTTP del protocolo); borrar desde el reproductor elimina el `.mp4` y su `.clip` hermano y deja intactos los demás ficheros; el `.clip` antiguo muestra el mensaje sin vídeo; Escape cierra; cancelar no borra; sin excepciones JS.
- `cargo test --workspace`: **172 tests**, 0 fallos (163 previos + 9).
## Instalador NSIS y arranque del motor (M10, 2026-11-23)

- `tauri.conf.json`: `bundle.targets = ["nsis"]`, `publisher = "OtomachiClips"`, `installMode = currentUser`, WebView2 `downloadBootstrapper` silencioso.
- `tauri.installer.conf.json` (overlay): `externalBin = ["binaries/otomachi-engine"]`. Va en overlay para que `cargo check`/`cargo test` no exijan el sidecar en clones limpios (ADR-015).
- `scripts/build-installer.ps1`: compila el engine en release, copia el sidecar a `apps/otomachi-desktop/binaries/otomachi-engine-x86_64-pc-windows-msvc.exe`, instala `tauri-cli ^2` si falta, ejecuta `cargo tauri build --bundles nsis` y copia el resultado a `dist/`.
- Instalador generado: `dist/OtomachiClips_0.1.0_x64-setup.exe` (3.62 MB).
- Dashboard: `engine_launcher.rs` sondea el pipe (750 ms); si no responde, lanza `otomachi-engine.exe` hermano del exe con `--pipe`, `CREATE_NO_WINDOW`, sin matarlo al cerrar. Tests de resolución de ruta (+5).
- `.gitignore`: sidecar `binaries/*.exe`, `dist/`, `*-setup.exe`, `*.msi`.
- Pendiente: autoarranque con Windows, firma de código, bandeja/control del motor.

`cargo test --workspace` → **168 tests**, 0 fallos, sin warnings (163 + 5 nuevos).

## Pausa en Ready y Autoarranque con Windows (2026-11-23)

- **Fix `EnumWindows`:** Win32 requiere `SetLastError(0)` antes de invocar `EnumWindows`; se añadió manejo de `0x00000000` (completado con éxito) y reintentos para errores transitorios de semáforo (`0x800700BB`), estabilizando las ejecuciones paralelas de tests multihilo.
- **Pausa de captura/codificación en `Ready`:**
  - `CaptureRunner` ampliado con `pause(&mut self)`, `resume(&mut self)` y `is_paused(&self) -> bool`.
  - El hilo de pipeline (`otomachi-engine::pipeline`) se duerme en intervalos de 50 ms mientras está en pausa; no realiza polling de WGC, copias de texturas D3D11 a CPU, conversión de color NV12 ni codificación H.264.
  - El hilo de audio (`otomachi-engine::audio`) igualmente purga buffers y se duerme sin generar silencio ni procesar AAC mientras está en pausa.
  - Al reanudar (`start_replay`): el reloj CFR y el pacer de video se reinicializan para arrancar en `pts = 0`, el encoder MFT fuerza un keyframe IDR (`request_keyframe`), y el hilo de audio readquiere el nuevo origen de tiempo sincronizado con el primer frame de video reanudado.
  - El buffer de replay existente en `Ready` se preserva para permitir guardar clips tras detener la grabación.
  - Al reanudar, `start_replay` vacía los buffers de video y audio (con runner real): los pts se reinician en 0 y mezclarlos con paquetes previos a la pausa rompería la línea temporal del MP4.
- **Autoarranque con Windows (M10):**
  - Módulo `autostart.rs` en `otomachi-desktop` gestionando la clave de registro `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` con el valor `"OtomachiClips"`.
  - Comandos Tauri `get_autostart` y `set_autostart`.
  - Toggle en la vista de Ajustes ("Iniciar con Windows") conectado con feedback visual e inicialización al cargar.
  - Tests unitarios de roundtrip del registro en Windows (`autostart_toggle_roundtrip`) y tests de pausa/reanudación en `EngineService`.
- **Clips atómicos y log a archivo (ADR-018):** `.clip`/`.mp4` se escriben como `.part` y se renombran al terminar; si falla el MP4 o la BD se borran los archivos publicados; al arrancar se borran los `*.part` huérfanos. El motor escribe `<dir de config>/logs/engine.log` (el anterior queda como `engine.log.1`).

`cargo test --workspace` → **189 tests**, 0 fallos, sin warnings (3 ignorados).

## Bandeja del sistema y parada del motor (§17, 2026-11-23)
- **ADR-019:** `MessageType::ShutdownEngine` (IPC aditivo): el motor responde con el estado, vacía la respuesta y sale por la misma ruta que Ctrl+C (código 0). Test E2E `tests/engine_shutdown.rs`.
- Dashboard: comando `shutdown_engine`, botón "Detener motor" en Ajustes con diálogo de confirmación. Bandeja (`tray.rs`): Abrir, Guardar clip, Iniciar/Detener replay, Salir (el motor sigue), Detener motor y salir; clic izquierdo abre la ventana; sondeo de estado cada 2 s. La X de la ventana la oculta en la bandeja.
`cargo test --workspace` → **240 tests**, 0 fallos, sin warnings (3 ignorados).
- No verificado a mano: el menú de la bandeja y el clic en el icono (sin test automático).

## Recuperación de captura (§7/§20, 2026-11-23)
- **ADR-020:** un `Fatal` del pipeline real pasa a `Recovering` y reinicia el pipeline (mismo origen/config) tras 1, 2, 4, 8, 16 s; éxito = nuevo `Stream`, vuelve a `Capturing`/`Ready` (en pausa) y limpia `last_error` y buffers. Tras 5 fallos: `Failed` con "Capture failed and could not recover after 5 attempts: ...". `SetSource`/`Reconfigure` cancelan reintentos y sacan de `Failed`.
- No verificado: device lost real (no se puede provocar sin hardware); solo tests con `FakeRunner`.
- Fix (2026-12-03): `try_grab` comprueba cada 1 s `GetDeviceRemovedReason` y, en fuentes `Application`, que la ventana principal del proceso siga siendo la capturada; si no, devuelve `Err(Device)` y se reinicia el pipeline (antes: clips negros o con contenido ajeno hasta reiniciar la app). Ventana minimizada (`None`) no cuenta como reemplazo.

## Códecs HEVC y AV1 (fase A, 2026-11-23)
- **ADR-021:** `MfVideoEncoder` (alias `MfH264Encoder`) con `EncoderSettings.codec` (`Codec::{H264,Hevc,Av1}` en `otomachi-common`, serde en minúsculas); `list_video_encoders(codec)`. HEVC/AV1 solo con MFT hardware (sin software: `Unsupported`). `Mp4Writer::new_with_codec` escribe `hvc1+hvcC` y `av01+av1C`; `StreamInfo.codec` llega hasta el muxer. El pipeline sigue fijo en H.264 (selección por config/IPC/UI = fase B).
- Verificado en esta PC (RTX 3060): NVIDIA HEVC hardware → MP4 → `ffprobe` `codec_name=hevc`, 640x360, 60 frames; `ffmpeg` sin errores. Sin encoder AV1 (Ampere): tests omitidos con motivo.
- No verificado: AV1 de extremo a extremo, AMD e Intel (HEVC/AV1). Reproducir HEVC en Windows requiere "HEVC Video Extensions".

## Selección de códec (fase B, 2026-11-23)
- `EngineConfig.video_codec` (TOML, `h264` por defecto; ficheros antiguos cargan igual) -> `PipelineConfig.codec` -> `CaptureRunner::restart(.., codec)`. IPC: `Reconfigure { fps, bitrate_kbps, codec: Option<String> }` (el JSON antiguo sin `codec` sigue válido), `GetEncoders`/`EncodersResponse(Vec<EncoderEntry>)`, `EngineStatus.codec` y `ipc::EngineConfig.video_codec`. Códec desconocido o sin encoder hardware => `ErrorResponse`. Cambiar el códec reinicia el pipeline, vacía buffers y se guarda.
- UI: Settings tiene un `<select>` solo con códecs con encoder hardware (más el configurado); el dashboard muestra `HEVC · <MFT> (hardware)`; el reproductor explica que HEVC/AV1 necesitan la extensión de Microsoft Store (el códec del clip se lee del `hvcC`/`av1C` del MP4 solo cuando falla la reproducción).
- Verificado: `apps/otomachi-engine/tests/hevc_real.rs` (WGC -> NVIDIA HEVC -> MP4 -> `ffprobe` `codec_name=hevc` + `ffmpeg` sin errores). No verificado: UI con clics, AMD/Intel, AV1.

## Superficie de ajustes (bloque 1, ADR-022, 2026-11-23)
- IPC aditivo: `UpdateSettings(SettingsPatch)` (todo `Option`, atómico, valida antes y nombra el campo inválido), `GetAudioDevices`/`AudioDevicesResponse`, `SaveReplay.source`, `EngineStatus.{hotkey,hotkey_registered,clips_saved,last_clip,last_save_error}` y campos nuevos en `ipc::EngineConfig`. `Reconfigure` sigue funcionando (mismo código).
- Config nueva: `replay_enabled`, `system_audio_enabled` (alias de `audio_enabled`), `mic_enabled`, `mic_device_id`, `output_resolution`; `quality_preset` pasa a `rendimiento|equilibrado|alta|personalizado` (las etiquetas antiguas cargan).
- Hotkey cambiable en caliente (`HotkeyController`, ahora en la lib del engine); si la combinación está ocupada se mantiene la anterior. Instant Replay on/off persistente. La carpeta de clips cambia sin mover `clips.db`; el borrado solo actúa dentro de la carpeta de la BD y las carpetas añadidas con `StorageManager::add_clip_dir`.
- Bloque 2 (mic y `output_resolution`) y bloque 3 (UI, aviso y carpeta) cerrados: ver las dos secciones siguientes.

## Micrófono y escalado (bloque 2, ADR-023, 2026-11-23)
- Mic: `audio::Mixer` suma loopback y micrófono (cada uno con su `AudioTimeline` QPC) en una sola pista AAC 48 kHz estéreo; cualquiera puede ir solo. Si el mic no abre, el audio del sistema sigue y `PipelineEvent::Warning` llega a `EngineStatus.warning` (sin recuperación).
- Escalado: `fit_size` + `bgra_scale_to_nv12` (bilinear, una pasada junto a la conversión a NV12); codificador, MP4 y `stream_resolution` usan el tamaño escalado; nunca se amplía.
- Tiempos del escalador (release, un hilo, ruido sintético): 2560x1440 -> 1080p 14.2 ms/frame; 1920x1080 -> 720p 6.3 ms/frame (conversión sin escalar 1080p: 5.5 ms). A 60 fps con fuente 1440p el escalado consume casi todo el presupuesto de frame.
- Pruebas reales (`apps/otomachi-engine/tests/mic_scale_real.rs`): mic (HyperX QuadCast S) solo y mezclado con loopback producen ~94 frames AAC en 2 s; monitor 1920x1080 -> 720p da `1280x720` en ffprobe y ffmpeg decodifica sin errores. No verificado: que el mic grabe voz audible (solo se comprueba que hay frames AAC), micrófono desconectado en caliente, dispositivos que no aceptan 48 kHz.

## Aviso de clip y preferencias de escritorio (bloque 3, ADR-024, 2026-11-26)
- Aviso "Clip guardado": overlay Tauri transparente, sin foco, transparente a los clics y excluido de la captura (`WDA_EXCLUDEFROMCAPTURE`), arriba a la derecha del monitor principal; se oculta a los 3 s. La bandeja sondea cada 500 ms y `overlay::Tracker` distingue un guardado (`clips_saved` sube) de un error nuevo (`last_save_error`), e indica el origen (`hotkey`/`tray`/`ui`). Un contador de generación evita que un temporizador viejo oculte un aviso nuevo.
- Sonido del sistema al guardar (`PlaySoundW`, asíncrono) y preferencias solo del escritorio en `ui-prefs.txt` (junto a la config del motor), editables en Ajustes → General. No pasan por el motor.
- Selector nativo de carpeta (`SHBrowseForFolderW`, comando `pick_folder`), Ajustes reorganizados en tarjetas y guardado desde la bandeja con `source: "tray"`; el dashboard lista los avisos no fatales (`EngineStatus.warning`, ADR-023).
- `cargo test --workspace` → **324 tests**, 0 fallos (4 ignorados de hardware); `cargo fmt --all --check` y el clippy de `scripts/check.ps1` limpios.
- No verificado a mano: pantalla completa exclusivo (puede tapar el aviso), sonido con auriculares, multi-monitor con DPI distinto y el menú de la bandeja.

## Robustez de almacenamiento (ADR-025, 2026-11-26)
- **Guardado seguro:** aviso `No hay espacio en disco: faltan X MB en <carpeta>` antes de escribir (estimación + 200 MiB), `sync_all` antes del renombrado atómico de `.part`; tests de disco insuficiente y de renombrado fallido.
- **Miniaturas en la biblioteca:** el pipeline envía cada ~2 s una copia reducida (320 px, BGR) del último frame (readback de un frame en la ruta GPU, nunca por frame); al guardar, el servicio la codifica a JPEG con WIC (sin dependencias nuevas) en `<stem>.jpg` junto al `.mp4` (`.part` + renombrado). Un fallo solo se registra, nunca falla el guardado. El borrado completo y la limpieza de `.part` la cubren; la UI muestra la imagen (72×40, `object-fit: cover`) y cae al glifo si no existe (clips antiguos, sin backfill).
- **Esquema versionado:** `PRAGMA user_version` = 1. `migrate()` crea la tabla y el índice `clips_created_at` en una transacción; una base antigua (v0 con la tabla) migra sin perder filas y una de una versión futura se rechaza con un mensaje que pide actualizar. Todas las conexiones pasan por `open_db()` con `busy_timeout` de 5 s (motor y dashboard abren conexiones separadas).
- **Disco lleno:** `otomachi_storage::free_space_bytes()` (`GetDiskFreeSpaceExW`; `None` si no se puede saber) y, antes de escribir, `ensure_clip_space()` compara con paquetes × copias (`.clip` + `.mp4`) + 16 MiB de margen. Si no cabe, el guardado falla con "not enough disk space in ...". Los errores 112/39 de `WriteFile`/rename se traducen a "disk full while writing the clip".
- `cargo test --workspace` → **331 tests**, 0 fallos (4 ignorados de hardware); `cargo fmt --all --check` y el clippy de `scripts/check.ps1` limpios.
- No probado con un volumen realmente lleno (solo con el chequeo forzado en tests).

## Ritmo de captura y fuentes por proceso (ADR-026 pasos 1-4, 2026-11-26)
- `FramePacer`: espera hasta `due + intervalo/2` antes de repetir, y un frame real tardío tras una repetición se acepta sin mover la rejilla (`accept_repeat`). Tests de pacer (fuente lenta, jitter ±1/3, tardío tras repetición).
- `WgcCapture`: `FrameMeta.timestamp` sale de `SystemRelativeTime`; frames a menos de medio intervalo del anterior se descartan antes de la copia GPU→CPU; `SetMinUpdateInterval` (errores ignorados); `GraphicsCaptureItem.Closed` hace fallar `next_frame` (recuperación ADR-020).
- Fuentes `process:<exe>` y `auto` (`parse_dynamic_source`/`resolve_dynamic`) → `Application { pid }`; `auto` sin ventana a pantalla completa usa el monitor principal. UI: "sin encoder hardware" solo con la lista cargada.
- Pendiente: ruta GPU (paso 5) y medir con un juego real.

## Grabación a 120 fps (ADR-027, 2026-11-26)
- Valores de fps 30/60/120 (120 = preset "personalizado"). Pacer: repeticiones con el pts del hueco, margen según el refresco, `skipped_slots` en la línea de stats; pool de WGC de 4.
- Medido (RTX 3060, 1080p, 143 Hz, fuente `flip_source` con carga de GPU): 120 fps captured 143,9, encoded 120,0, repeated 0, skipped 0 (5 min); 60 fps encoded 60,0. Clip 60 s: `120/1`, 7126 frames, A/V a 36 ms.
- Replay limitado a 60 s (UI 15 s/30 s/1 min; el engine rechaza más y recorta configs antiguas a 60 s).
- Herramienta de perfil: `crates/otomachi-capture-win/examples/flip_source.rs` (`tests/performance/README.md`).

## Captura por ventana o juego desde la UI (ADR-026 paso 6, 2026-11-26)
- Ajustes > Pantalla: "Juego automático" (`auto`) y, con "mostrar ventanas", "Ventana: <título> (<exe>)" (`process:<exe>`, una entrada por ejecutable). La config guarda el spec (`auto` / `process:<exe>` / `monitor:N`), nunca un pid; valores antiguos (`monitor:N`, `window:HWND`) siguen válidos. IPC sin cambios.
- Recuperación (ADR-020): cada reintento pasa el spec al runner, que lo vuelve a resolver. Con fuente dinámica los reintentos no se rinden (cada 2 s como máximo) y el motor sigue en `Recovering` hasta que el juego vuelve (`recovery_delay`).
- `WgcCapture` vigila también `IsWindow(hwnd)`: `GraphicsCaptureItem.Closed` no se disparaba al matar el proceso.
- Test real `tests/dynamic_source_real.rs`: ventana propia (copia renombrada de powershell.exe), `process:<exe>`, cerrar, comprobar `Recovering`, reabrir y comprobar que vuelve `Capturing`.
- Arranque con `process:<exe>` cerrado: el motor conserva el spec y espera en `Recovering` (`wait_for_source`) hasta que el juego abre. 
- `auto`: `watch_auto_source` vuelve a resolverlo cada 2 s y reinicia la captura (`set_source("auto")`, la config sigue en `auto`) al aparecer un juego a pantalla completa; histéresis de 2 comprobaciones seguidas y se mantiene el juego mientras su ventana exista (`auto_should_switch`). Sin test de hardware real (requiere ventana a pantalla completa en primer plano).

## Sincronización del audio al guardar (2026-11-26)

- Causa: el audio llega con la latencia del encoder AAC, así que al guardar en vivo el último frame de audio acaba decenas de ms antes que el último de vídeo; la ventana por pts del clip cortaba el audio al final del vídeo y la pista quedaba corta. No era un desfase constante ni AAC priming (el inicio estaba alineado: el primer delta de `stts` absorbe el offset).
- Fix (`service.rs::av_window`): el MP4 recorta la cola de vídeo hasta medio frame tras el último frame de audio disponible y vuelve a cortar el audio por pts a ese rango. El `.clip` no cambia. Contrato del muxer sin cambios (sin ADR nuevo).
- Medido con `av_real` (guardado en vivo, 20 s, ffprobe, `OTOMACHI_IT_FPS`): 60 fps HEAD 42.7 ms -> 7.3 ms; 120 fps HEAD 30.7 ms -> 1.0 ms; inicio vídeo/audio 0.000 s en ambos. Tests: `av_window_drops_video_tail_past_the_last_audio_frame` y `av_real` (<= 20 ms).

## Bloqueos / deuda conocida

- `EvictionPolicy::Age` deja huecos (`None`) que `get()` no contempla; no la usa el engine.
- El pipeline real copia los frames a RAM (sin zero-copy) y escala en CPU; el encoder prefiere hardware y cae a software si es necesario.
- El `.mp4` no escribe B-frames (`ctts`) ni faststart; el `.clip` sigue escribiéndose junto al `.mp4`.
- Reproductor: sin miniaturas; los FPS mostrados son los configurados, no los medidos del MP4.
- El instalador NSIS no está firmado (SmartScreen avisa) y no hay auto-update.
- Audio: sin audio por proceso; `otomachi-audio` no tiene reconexión si el dispositivo desaparece (la pista del clip termina antes que el vídeo).
- Encoder: la entrada NV12 va en memoria del sistema (sin `IMFDXGIDeviceManager`); HEVC/AV1 solo por hardware; AMD/Intel y AV1 sin verificar.

## Próxima acción concreta

1. **Rendimiento:** conversión NV12 en GPU + `IMFDXGIDeviceManager` (zero-copy) y medir antes/después; hoy la captura copia GPU→CPU y escala en CPU.
2. **Producto:** miniaturas en la biblioteca y pantalla de diagnósticos; firma del instalador NSIS.
3. **Robustez restante:** reconciliar la biblioteca al arrancar (filas sin fichero y ficheros sin fila) y límite de espacio configurable.

## CI (2026-11-26)
- `.github/workflows/ci.yml` (`windows-latest`, push y PR a `main`): checkout, Rust estable con rustfmt+clippy, `Swatinem/rust-cache` y `./scripts/check.ps1` (fmt, clippy con sus flags, tests).
- Tests de hardware que se saltan solos (`SKIP`/`skipped` por stderr): sin monitor, sin endpoint WASAPI de render/captura, sin encoder HEVC por hardware, sin ffprobe/ffmpeg, WGC no soportado o sin ventana, y fallo fatal del pipeline sin paquetes. Si hay `CI` y el pipeline no produce ningún frame, el test se salta (sesión sin escritorio). Con hardware presente las aserciones no cambian.
- No verificable aquí: la ejecución real en GitHub Actions.

## Instalador y portable verificados (2026-11-26)
- `build-installer.ps1` y `build-portable.ps1` generan OtomachiClips sin cambios de código: `dist/OtomachiClips_0.1.0_x64-setup.exe` (3.79 MB) y `dist/OtomachiClips-portable.zip` (6.19 MB). Restos `ClipCore-*` de `dist/` borrados.
- Instalación silenciosa (`/S`, currentUser): `%LOCALAPPDATA%\OtomachiClips\{otomachi-desktop,otomachi-engine,uninstall}.exe` + acceso directo `OtomachiClips.lnk` en el menú Inicio; el icono extraído del exe instalado es el nuevo. El escritorio instalado encuentra el motor hermano y ambos procesos corren desde la carpeta de instalación.
- Desinstalación silenciosa: borra ficheros y acceso directo; conserva `%APPDATA%\OtomachiClips` y `Videos\OtomachiClips`. No añade valor de autoarranque.
- Portable: el `.bat` arranca ambos procesos desde la carpeta descomprimida.

## Respaldo a CPU de la ruta GPU, con tests (ADR-026 paso 5, 2026-11-26)
- `otomachi-encoder-win::fault` (feature `fault-injection`, inerte sin ella) fuerza: MFT rechaza `SET_D3D_MANAGER`, falla el video processor y `encode_gpu` falla tras N frames. `apps/otomachi-engine/tests/gpu_fallback_real.rs` tiene un test por caso: el motor sigue por la ruta CPU, fallback registrado una vez, pts monótonos, buffer sin reiniciar, clip decodificable (ffprobe/ffmpeg) con frames = paquetes.
- Hueco por recrear el encoder en el fallo en marcha: ~8 frames a 60 fps. Sin bugs hallados. Sin probar en AMD/Intel reales.

## Voces al guardar (ADR-024, 2026-11-26)
- Sonido al guardar con voces WAV (6 de éxito al azar sin repetir, 1 de error, 1 de disco lleno) desde `sounds/` (gitignored; `scripts/import-sounds.ps1`), volumen configurable (`sound_volume`, defecto 45) con deslizador y botón "Probar" en Ajustes. Sin las voces no suena nada. Probado: tests de prefs/picker/mapeo/escalado y `PlaySoundW` devolviendo TRUE con los ficheros reales; no verificado a oído ni el empaquetado NSIS con `resources`.

## Un solo sonido al guardar y `clips.db` autorreparable (2026-11-26)
- El motor ya no hace `MessageBeep` al guardar con el atajo; el escritorio (que se entera por el sondeo de `clips_saved`) es el único que suena, con la voz. Sin voces: silencio, nunca un sonido de Windows (`overlay::play_sound` eliminado). `RegisterHotKey` consume Alt+V, así que la ventana enfocada no recibe el "ding".
- `no such table: clips` (20:45:15-23): el usuario borró a mano el contenido de `Videos\OtomachiClips`, `clips.db` incluido, con el motor en marcha; el siguiente `Connection::open` creó un fichero vacío sin esquema. Evidencia: `clips.db` creado a las 17:45:15 locales (=20:45:15 UTC del log), carpeta sin clips, 7 guardados OK justo antes y fallos solo hasta que otro `StorageManager::new` (escritorio) migró. Arreglo: `open_db` aplica siempre la migración idempotente (una lectura de `user_version` cuando ya está al día); `list_clips` del escritorio no crea una biblioteca vacía si falta el fichero. Test: `save_survives_clips_db_deleted_while_running`.

## Aviso pulido estilo Windows 11 (ADR-024 addendum, 2026-11-26)
- Overlay con fundido + deslizamiento (200/250 ms) hecho en CSS, tarjeta oscura con avatar, "Últimos N s · X fps", variante de error roja y barra de progreso de 3 s; Rust solo muestra/oculta la ventana y emite `overlay-show`/`overlay-hide`. Verificado con capturas reales (entrada, espera, salida, error); fondo transparente sin rectángulo. Sin verificar: multi-monitor con DPI distinto.

## Subida a Media Host (ADR-028, 2026-11-26)
- Ajustes "Subida" (host, clave, subida automática, "Probar conexión"), botón "Subir"/"Copiar enlace" en la biblioteca y en Últimos clips, aviso "Subiendo…" / "Enlace copiado" / "No se pudo subir". Resultado en `<clip>.upload.json`, que se borra con el clip. Tests: prefs (incl. ficheros viejos y clave no serializada), base de enlaces con y sin subdominio, subida contra un servidor HTTP local (éxito, 413, 401) y sidecar.
- Sin hacer: borrar el fichero remoto desde la app, borrar la clave guardada sin sobrescribirla, reintentos automáticos.

## Clips de la duración exacta (ADR-008 addendum, 2026-11-27)
- Fix: "guardar últimos 15 s" salía de ~14 s porque se cortaba en el primer keyframe posterior a `start`. Ahora se corta en el último keyframe anterior y una lista de edición (`elst`) oculta el pre-roll; buffer +1 GOP. Con hardware real, 15 s: 60 fps -> `format=duration` 15.000 s (antes 14.600), 120 fps (pantalla ~97 fps) -> 15.020 s (antes 14.325); A/V fin <= 20 ms; ffmpeg decodifica sin errores. Tests: corte por keyframe, bytes `elst`, `av_real` con `OTOMACHI_IT_SAVE_SECS`.
- Sin verificar: reproductores que ignoren `elst` mostrarían la duración con pre-roll (<= 1 s de más); HEVC/AV1 no se midieron con ffprobe (el muxer es común).

## Encoder en el adaptador de captura (ADR-026, 2026-11-27)
- En portátiles híbridos el MFT hardware se elige primero en el mismo adaptador que el device de captura (LUID, con respaldo por fabricante) para no perder la ruta GPU. Log `encoder adapter selection ... matches_adapter=`. Test de orden puro. Con una sola GPU (RTX 3060) `gpu_frames=true` sigue igual. Sin verificar en un portátil híbrido real.

## Selección de codificador estilo OBS (ADR-026, 2026-11-27)
- Ajuste "Codificador de vídeo": Automático o un encoder concreto (hardware por adaptador, o software H.264). Campos opcionales nuevos `video_encoder` / `SettingsPatch.encoder` / `EncoderEntry.{id,adapter}`. Tests: ids, plan de resolución con respaldo, ajuste del servicio y clips reales por encoder (RTX 3060). Sin verificar: portátil híbrido, AMD/Intel.

## NVENC directo (ADR-030 fases 0-5, 2026-11-27)
- `nvenc/` carga `nvEncodeAPI64.dll` en tiempo de ejecución, comprueba la versión de API, duración de sesión NV12 sobre el device D3D11 del adaptador NVIDIA (por LUID), CBR 1 s, GOP = fps, sin B, preset P3/P5/P6 desde `quality_preset`, `codec_config()` Annex-B y `nvEncGetSequenceParams`.
- `WinVideoEncoder` (fachada `Mf | Nvenc`) sustituye a `MfH264Encoder` en el pipeline. Un id `nvenc:*` o `Auto` con device NVIDIA prueba SDK → MFT → respaldo CPU; `OTOMACHI_NVENC_SDK=0` desactiva el SDK. Log `backend=nvenc-sdk|mf` y "En uso" con `· SDK`; lista de encoders y contratos IPC/MP4 sin cambios. El servicio limpia el replay si cambia el SPS/PPS al cambiar de backend.
- **check.ps1**: en `2163276` fallaban 4 tests NVENC con `nvEncOpenEncodeSessionEx: INVALID_VERSION (15)` (sesiones hardware creadas en paralelo; misma causa de la access violation intermitente). `hw_lock()` serializa esos tests; 4 repeticiones en verde (38/38).
- **Medido** con `flip_source` 1080p a 60/120 fps, release, 65 s por caso (RTX 3060, driver 621.24): SDK 60 CPU 0,60 % / 60,0 fps codificados / 0 encodes lentos; MFT 60 0,61 % / 59,9; SDK 120 0,84 % / 119,9; MFT 120 1,03 % / 119,6. Clips de 15 s por ruta: 900/1 800 frames decodificados, duración 15,000-15,004 s, A-V 0-2 ms, sin errores de ffmpeg. Bitrate con color plano queda por debajo del objetivo (CBR no rellena); con ruido está dentro de ±10 %.
- Sync vs async: p99 real 4,80 ms a 120 fps (4,17 ms de criterio) pero 0 encodes lentos y 119,9 fps de extremo a extremo; no se añade el anillo asíncrono. Sin verificar: portátil híbrido (logs esperados en ADR-030) y AV1 en Ada.

## Conversión NV12 en GPU para el encoder software (ADR-026 addendum, 2026-11-27)
- Aplica al MFT software del plan `Software` explícito (el respaldo de `auto` sin encoder hardware sigue usando la ruta CPU). El plan `Software` ya no apaga los frames GPU: el pipeline arranca la captura con `gpu_frames=true` (salvo `OTOMACHI_GPU_PATH=0`) y, tras `start`, cae a CPU si no hay device D3D11. El MFT software recibe NV12 desde GPU con `nv12_memory_buffer`; antes hacía copia BGRA a CPU, recorte y escalado en CPU.
- `Nv12Readback` en `encoder-win/src/gpu.rs` reutiliza el `ID3D11VideoProcessor`, con staging NV12 reutilizado entre frames (recreado solo al cambiar el tamaño). Un fallo del video processor o del readback activa `leave_gpu_path` y la ruta CPU: la grabación continúa. Miniaturas cada 2 s y contratos `Capture`/`Encoder`/`Muxer`, IPC y `clips.db` sin cambios; NVENC y MFT hardware intactos.
- Bench release (RTX 3060, 60 iteraciones): CPU 1080p **4,864 -> 4,833 ms/frame** (sin cambio); CPU 1440p->1080p **15,082 -> 14,890 ms/frame**; CPU 1080p->720p **7,391 -> 6,211 ms/frame**. Ruta nueva GPU->NV12->CPU: **1,871 ms/frame** a 1080p y **1,472 ms/frame** de 1440p a 1080p (~2,6x y ~10x frente a sus rutas CPU).
- Tests nuevos: NV12 leído contra `bgra_to_nv12` con tolerancia 4 y reutilización del staging; codificación real de 3 texturas con el MFT software. `cargo test -p otomachi-encoder-win --release gpu::tests`: 5 pasan (2 son los nuevos, el bench queda ignorado). Sin verificar: GPUs AMD/Intel, portátil híbrido y AV1 (el plan software es solo H.264).
- Doble staging (2026-11-27): `Nv12Readback` alterna dos texturas NV12: copia el frame N en un slot mientras hace `Map` del N-1 en el otro, con 1 frame de latencia y los pts/duration guardados por slot; `drain_sync` y `leave_gpu_path` envían el pendiente antes del drain. Bench estable con el ring: **1,554 -> 1,125 ms/frame** a 1080p y **1,429 -> 1,172 ms/frame** de 1440p a 1080p. Tests nuevos: N entradas → N paquetes tras el drain con pts crecientes e iguales a los de entrada (alineados a ticks MF de 100 ns) y un solo frame + drain → 1 paquete. Al pausar se descarta el pendiente del ring (el buffer se vacía y la línea de tiempo se reinicia al reanudar).
- Reintento de la ruta GPU (2026-11-27): un fallo puntual en `encode_gpu` drena el encoder viejo con `drain_and_send` (antes se soltaba sin drain) y reprograma la GPU a 30/60/120/240/300 s, máximo 5 intentos y reinicio tras 60 s sanos, solo si `OTOMACHI_GPU_PATH!=0` y hay device; el sitio A (encoder sin ruta GPU) sigue permanente. Tests: backoff puro y test real con `Fault::EncodeGpuAfter` que recupera la ruta GPU (3 `Stream`) sin perder frames ni romper el clip.
