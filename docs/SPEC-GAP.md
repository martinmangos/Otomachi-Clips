# OtomachiClips — Brechas frente a la especificación maestra

**Fecha:** 2026-11-23. Auditoría de solo lectura del código (no de la documentación). Las referencias de línea son de esa fecha.
Leyenda: ✅ hecho · 🟡 parcial · ❌ falta.

## Criterios de aceptación del MVP (§33)

| Criterio | Estado | Evidencia / nota |
|---|---|---|
| Engine arranca sin UI | ✅ | `apps/otomachi-engine` |
| Captura real (WGC) | ✅ | `crates/otomachi-capture-win` |
| Encoder de hardware efectivo identificado | ✅ | `EngineStatus.encoder`/`encoder_hardware` + dashboard (ADR-017) |
| Vídeo reproducible | ✅ | ffprobe/ffmpeg en tests reales |
| Audio del sistema | ✅ | loopback WASAPI + AAC |
| Micrófono | ✅ | mezclado en la pista AAC (ADR-023) |
| Resolución de salida | ✅ | nativa/1080p/720p (ADR-023) |
| Sincronización medida | ✅ | desfase 8–11 ms (STATE.md) |
| Replay configurable | ✅ | |
| Hotkey guarda clip | ✅ | ADR-013 (falta validar en pantalla completa exclusiva) |
| Clip sin detener captura | ✅ | |
| UI se cierra sin parar engine | ✅ | |
| Configuración persiste | ✅ | ADR-014 |
| Errores no silenciosos | 🟡 | software solo con `allow_software_encoder`; `last_error` visible en el dashboard. Fallos de captura → `Recovering` y reinicio automático del pipeline (ADR-020); `Failed` solo tras 5 intentos |
| Recursos liberados al cerrar | 🟡 | apagado ordenado del pipeline; sin `ShutdownEngine` |
| Tests del buffer | ✅ | 11 tests (sin property-based) |
| Benchmark inicial | ✅ | `docs/PERFORMANCE.md`: Fortnite (lobby, ~240 fps): sin pérdida de FPS medible, P95 +3.6 %; motor 4.5 % CPU / ~160 MB. Falta partida sin límite de FPS |
| Limitaciones documentadas | ✅ | STATE.md |

## Motor

### IPC (§5, §19)
- ❌ Versión de protocolo: solo en un comentario (`otomachi-ipc/src/lib.rs:8`); `IpcMessage` sin campo de versión.
- 🟡 Timeouts: solo la sonda de 750 ms (`engine_launcher.rs:20`); `one_shot` y `call()` sin timeout; `IpcError::Timeout` nunca se construye.
- ❌ Cancelación.
- 🟡 Seguridad del pipe: `first_pipe_instance` sí; sin DACL propia (depende del DACL por defecto de Windows y de `reject_remote_clients` por defecto de tokio; sin verificar).
- ❌ Eventos push al UI: el dashboard sondea cada 1.5 s (`ui/main.js:166`).
- ❌ Comandos: `ListEncoders`, `GetCapabilities`, `GetPerformanceSnapshot`, `GetRecentClips` (el desktop lee SQLite directo), `ShutdownEngine`.

### Codificación y captura (§7, §8, §9)
- ❌ Zero-copy: copia GPU→CPU (`otomachi-capture-win/src/lib.rs:500`) + `bgra_to_nv12` en CPU (`otomachi-encoder-win/src/lib.rs:228`). Cuello de botella probable (~10–20 fps reales a 1080p en tests).
- 🟡 `EncoderCapabilities` existe (`otomachi-common/src/encoder.rs:55`) pero solo se usa en tests.
- 🟡 Presets de calidad: `QualityPreset` sin efecto en el encoder.
- 🟡 Códecs (§7): HEVC y AV1 por Media Foundation + MP4 (`hvc1`/`av01`, ADR-021). Seleccionable por config (`video_codec`), IPC (`Reconfigure.codec`, `GetEncoders`) y UI (Settings lista solo códecs con encoder hardware, §8/§9); cambiar de códec reinicia el pipeline. HEVC verificado de extremo a extremo con NVIDIA (RTX 3060); AV1, AMD e Intel sin verificar; UI sin probar con clics.
- 🟡 GOP fijo a 1 s, no configurable.
- ❌ HDR (detección/aviso), fallback DXGI Desktop Duplication.
- 🟡 Device lost / access lost: recuperación por reinicio del pipeline (backoff 1-16 s, 5 intentos, ADR-020); sin detección específica de DXGI (cualquier `Fatal` se trata igual) ni prueba con hardware real.
- 🟡 `Microsoft AVC DX12 Encoder` aparece como `hardware: true, vendor: Software`.

### Replay buffer (§10)
- 🟡 Límite por bytes: `total_bytes` se mide pero no se limita.
- ❌ Modo disco, metadatos de discontinuidad, property-based tests.
- 🟡 Protección durante el guardado: solo el mutex del servicio.

### Audio (§11)
- ✅ Micrófono en el engine (ADR-023): una pista AAC mezclada (loopback + mic, clamp), alineada por QPC. 🟡 Sin pistas separadas, sin ganancia/mute, sin compensar latencia del dispositivo.
- 🟡 Escalado de salida (`output_resolution`, ADR-023): bilinear en la conversión BGRA->NV12 (CPU); sin prefiltro por encima de ~2x.
- ❌ Audio por proceso, reconexión de dispositivo, ganancia/mute.
- 🟡 Drift: timeline QPC sin medición ni corrección.

### Pipeline y rendimiento (§12, §13, §22)
- 🟡 Colas acotadas (512); `frames_dropped` no se expone.
- ✅ Governor sin efecto: resuelto por borrado del código muerto el 2026-11-27 (`allowed_growth()` no tenía llamadores).
- ❌ Métricas por IPC, exportación de diagnóstico, eventos estructurados (`EncoderOverloaded`, `CaptureLost`, …).

## Escritorio (§16, §17)
- 🟡 Dashboard: falta GPU/encoder, estimación de RAM, problemas detectados; hotkey mostrada como texto fijo.
- 🟡 Biblioteca: sin miniaturas, búsqueda, filtros, orden, renombrar, exportar, acciones por lotes.
- ❌ Pantalla de grabación (micrófono, audio, encoder, presets) y pantalla de diagnósticos.
- ✅ Hotkey configurable desde la UI (Ajustes → Instant Replay, captura de combinación; ADR-022).
- ✅ Bandeja del sistema y parada del engine desde la UI (ADR-019).
- ✅ Notificación de clip: overlay sin foco y excluido de la captura + sonido del sistema (ADR-024).
- 🟡 Accesibilidad: foco visible solo en inputs; sin `aria-label` en botones de icono.

## Persistencia (§18)
- ✅ Migraciones versionadas de SQLite (`PRAGMA user_version` + índice `clips_created_at`, ADR-025).
- 🟡 Recuperación al arrancar: se borran los `*.part` huérfanos (ADR-018); falta reconciliar filas sin fichero y ficheros sin fila.
- ✅ Publicación atómica de clips (`.part` + rename, ADR-018).
- ✅ Detección de disco lleno antes de escribir y traducción de los errores 112/39 (ADR-025); sin límite de espacio configurable.
- ✅ Logs a archivo (`logs/engine.log`, ADR-018).
- 🟡 Metadatos: faltan juego, códec (el `StreamInfo` ya lo lleva, ADR-021), pistas de audio, etiquetas.

## Calidad, distribución y documentación (§21, §23–§25, §32)
- ❌ CI (`.github/workflows/` vacío); clippy sin verificar.
- ❌ Firma de código; opción de conservar clips al desinstalar.
- ❌ Test de 30 min; `tests/integration`, `tests/performance`, `tests/hardware` vacíos.
- ❌ Docs: `PRODUCT_SPEC.md`, `PLAN.md`, `DECISIONS.md`, `PERFORMANCE.md`, `COMPATIBILITY.md`, `CLAUDE.md`, risk register.
- ✅ Rechazo de GPUI documentado (ADR-006), sin prototipo.

## Orden sugerido

1. **Cerrar el MVP:** ✅ encoder efectivo y fallback en IPC/UI (ADR-017/021); benchmark inicial con PresentMon → `docs/PERFORMANCE.md`.
2. **Robustez:** ✅ publicación atómica, logs a archivo, migraciones SQLite, disco lleno y recuperación tras device lost (ADR-018/020/025); queda reconciliar la biblioteca al arrancar.
3. **Rendimiento:** ruta GPU (conversión NV12 en GPU + `IMFDXGIDeviceManager`), medida antes y después.
4. **Producto:** ✅ micrófono (ADR-023), ✅ hotkey desde la UI (ADR-022), ✅ aviso de clip (ADR-024); queda la pantalla de diagnósticos y las miniaturas.
5. **Calidad:** CI (fmt, clippy, tests), docs que faltan, risk register.
