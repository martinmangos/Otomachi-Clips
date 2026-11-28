# ADR-027: Grabación a 120 fps estable

Estado: aceptado e implementado (pasos 1-3 y prioridad del paso 6; `FrameArrived` sigue pendiente). Amplía ADR-022 (valores de fps) y ADR-026 (ritmo de captura).

## Contexto
Objetivo: grabar a 30, 60 o 120 fps; 120 debe sostenerse con un juego a 120 fps o más.
En ADR-026 la captura dio 24-39 fps con una animación de Chrome, y no se sabía si la fuente era lenta o la captura tenía un tope.

## Mediciones (RTX 3060, 1920x1080, monitor a 143 Hz (`Win32_VideoController.CurrentRefreshRate`), Win11 26300, 2026-11-26)
Fuente fiable: un programa D3D11 temporal con swapchain flip-discard en una ventana popup topmost a pantalla completa. Cambia el color de toda la pantalla en cada Present y presenta a más de 1000 fps. La fuente presenta así más rápido que el refresco, de modo que la pantalla cambia en cada vblank.
Banco de pruebas temporal: `WgcCapture` con ruta GPU, `next_frame` en bucle durante 5 s y distintos `set_target_fps`. Se mide la entrega de WGC sin el pacer.

| `set_target_fps` | `MinUpdateInterval` | fps entregados por WGC |
|---|---|---|
| ninguno | sin fijar (valor del sistema) | 59,0 / 59,6 |
| 30 | 16,7 ms | 34,8 |
| 60 | 8,33 ms | 68,7 / 71,9 |
| 120 | 4,17 ms | 143,7 / 144,1 / 130,3 |
| 144 | 3,47 ms | 70,6 (con Chrome) / 143,7 / 144,1 |

- Si no se fija `MinUpdateInterval`, WGC se limita a ~60 fps en esta versión de Windows. Para pasar de 60 hace falta la API.
- Con un intervalo mínimo de medio frame, WGC entrega cada vblank que cumple el mínimo: a 60 da 72 (una de cada dos a 143 Hz) y a 120 da el refresco completo.
- Chrome no es una fuente fiable: con una página `requestAnimationFrame` su contador marcó 91,7 fps y después dejó de registrar. La ventana no tenía el foco, así que probablemente Chrome la consideró ocluida y la limitó. Durante esa prueba WGC dio 43 fps con huecos de hasta 532 ms.
- Engine real (`otomachi-engine.exe` con config temporal, la misma fuente, 1-2 líneas de stats de 60 s):
  - 60 fps, 16 Mbps: `captured 71.2, encoded 59.9, repeated 0.2, dropped 11.6, slow 0`. Correcto.
  - 120 fps, 32 Mbps, pool de 2: `captured 132.1/128.8, encoded 117.0/116.2, repeated 0.5/0.6, dropped 15.6/13.2, slow 0`. CPU del engine: 14,8 s en 132 s (~11 % de un núcleo).
  - 120 fps, pool de 4 (cambio temporal, revertido): `captured 132.7/129.4, encoded 120.8/120.9, repeated 6.6/8.0, dropped 18.5/16.5, slow 0`.

## Causas
1. **Los 24-39 fps de ADR-026 venían de la fuente (Chrome), no de la captura.** Con una fuente fiable a 60 fps el pipeline da 60.
2. A 120 fps, con el pool de 2 se pierden ~3-4 huecos de la rejilla por segundo (116-117 codificados) y no se rellenan con repeticiones. Con el pool de 4 se cubren los 120 huecos, pero aparecen 7-8 repeticiones/s junto a 17 descartes/s: es el mismo síntoma de ritmo de ADR-026, ahora con un margen de 4,17 ms.
   Causa probable (no medida en aislamiento): el plazo de repetición se mide en tiempo de reloj (`Instant::now()`), con un margen de `interval/2`, mientras que la rejilla usa el tiempo de captura (`SystemRelativeTime`). A 120 fps el margen es menor que la latencia y el jitter de entrega de WGC (un vblank = 6,95 ms).
3. Que se codifiquen más de 120 frames/s (120,8) hace que el `CfrClock` avance más deprisa que el tiempo real: unos 0,4 s de desfase de A/V en 60 s. Es una suposición: falta comprobarlo con ffprobe.
4. WGC entrega ~130 de 144 posibles con la GPU al 100 %, incluso sin el engine (banco: 130,3). Es pérdida de vblanks en DWM y el pipeline debe tolerarla con repeticiones exactas.

## Decisión (plan por orden)
1. **Pacer robusto a 120** (`apps/otomachi-engine/src/pipeline.rs`: `FramePacer`, el bucle de `run`, `repeat_timeout`):
   - La repetición usa el pts del hueco (`due`), no el reloj, para que nunca mueva la rejilla.
   - El margen de repetición pasa a `max(interval/2, 1,5 × periodo de refresco)`, unos 10 ms a 143 Hz.
   - Contador nuevo `skipped_slots` en `PipelineStats` y en la línea de stats.
   - Test: fuente a 143,9 Hz con un 10 % de vblanks perdidos y de 0 a 7 ms de jitter de entrega debe dar entre 119,5 y 120,5 frames/s, con repeticiones solo en los huecos reales.
2. **Pool de WGC de 2 a 4** (`crates/otomachi-capture-win/src/lib.rs`: `CreateFreeThreaded` y `Recreate`). Medido: elimina los huecos perdidos. Cuesta 2 texturas BGRA más (16 MB de VRAM).
3. **Valor 120 permitido**:
   - `strict_fps` en `service.rs` pasa a aceptar 30, 60 o 120, y el texto del error cambia con él.
   - Se añade `<option value="120">` en `apps/otomachi-desktop/ui/index.html`.
   - `EngineConfig::validate` ya admite 1-240. `SettingsPatch.fps` y `Reconfigure.fps` son `u32`: **no cambia el esquema serde ni hace falta versionar**. Solo amplía los valores aceptados. Un desktop nuevo con un engine viejo recibe un error de validación claro, y se distribuyen juntos.
   - Sin preset nuevo: 120 es "personalizado". Si se quiere, puede añadirse "alta" a (120, 40 000) más adelante.
4. **Encoder**:
   - `gop_frames = fps` ya es 1 s.
   - B-frames 0 y `AVLowLatencyMode` siguen igual.
   - El anillo NV12 de 12 cubre 100 ms a 120 fps.
   - Bitrate recomendado: ~1,5 veces el de 60 fps.
   - NVENC Ampere hace 1080p120 H.264 y HEVC de sobra. Medido: 0 encodes lentos a 120 fps.
5. **Sin cambios necesarios**:
   - MP4 a 90 kHz da 750 ticks por frame exactos a 120 fps.
   - `replay_capacity = duración × fps` escala sola. La RAM depende del bitrate (40 Mbps × 60 s ≈ 300 MB).
   - La línea de stats ya está en frames/s.
   - Audio: sin cambios si se arregla el punto 3 de Causas.
6. **Opcional** si después de los pasos 1-2 sigue habiendo jitter: el evento `FrameArrived` en lugar del sondeo de 2 ms, y MMCSS "Capture" en el hilo del pipeline.
    - Implementado (2026-11-28): MMCSS "Capture" en el hilo del pipeline (revertido al salir), `IDXGIDevice::SetGPUThreadPriority(7)` al crear el device de captura y `D3DKMTSetProcessSchedulingPriorityClass(HIGH)` para el proceso (nunca `REALTIME`). Todo detrás de `OTOMACHI_GPU_PRIORITY` (activo por defecto, `"0"` lo desactiva); los fallos se registran con `warn!` y no detienen el pipeline. `FrameArrived` sigue **fuera de alcance**.
    - La misma línea `pipeline stats` añade p50/p99 por ventana de 60 s de `wait`, `copy` (`copy_to_slot`/`copy_frame`) y `encode` (`encode_gpu`/`encode_scaled_sync`), con histogramas fijos de 0,5 ms hasta 100 ms + cubo de desbordamiento. Solo al log, sin IPC.

## Verificación ("120 estable")
Usar la fuente D3D topmost o un juego a 120 fps o más, 5 minutos (5 líneas de stats). En cada línea:
- `captured ≥ 118`
- `encoded` entre 119,5 y 120,5
- `repeated ≤ 2`
- `dropped ≈ captured − 120`
- `slow_encodes 0`
- `skipped_slots 0`

En un clip de 60 s, ffprobe debe dar `r_frame_rate=120/1`, 7200 ± 2 frames y una duración de vídeo igual a la de audio con ±20 ms.
A 60 fps no debe haber regresión: `encoded 59,9-60,1` y `repeated ≤ 1`.

## Consecuencias
- Sin un `MinUpdateInterval` admitido, en Windows sin la API, el máximo real es ~60 fps. En ese caso, 120 debe avisar en el log.
- El banco temporal y la fuente D3D se revirtieron. Si se quieren conservar, conviene un `examples/vsync_source.rs` para repetir la verificación.

## Implementación y medición (2026-11-26)
- Pacer: la repetición usa el pts del hueco (`due`); margen `max(interval/2, 1,5 × periodo de refresco)` (`repeat_slack_ns`, refresco de `display_refresh_hz()` con 60 Hz por defecto); la rejilla tolera un frame hasta medio intervalo pasado `next` sin saltar un hueco (se estampa con `due`); un frame real que llega tarde tras una repetición se descarta en vez de codificarse (el vídeo nunca adelanta al tiempo real). Contador `skipped_slots` en la línea de stats. Test: fuente 143,9 Hz, 10 % de vblanks perdidos, 0-7 ms de jitter da 119,5-120,5 fps y 0 huecos saltados.
- Pool de WGC 2 a 4; `strict_fps` acepta 30/60/120; opción 120 en la UI. Sin cambios serde/IPC.
- Fuente de pruebas: `crates/otomachi-capture-win/examples/flip_source.rs` (ver `tests/performance/README.md`). Debe llevar carga de GPU (por defecto 100 clears a pantalla completa por frame): con la GPU casi ociosa los relojes bajan, el encode se alarga y WGC entrega solo ~108 fps incluso con el pacer antiguo.
- 120 fps, 32 Mbps, GPU path, fuente a 143 Hz, 5 líneas de 60 s: captured 143,5-143,9, encoded 119,8-120,0, repeated 0,0, slow 0, skipped_slots 0,23 en la primera línea (arranque: creación del encoder) y 0,00 en las demás. Pacer antiguo en la misma fuente: encoded 119,8 y repeated 0,0 (el cambio al pacer nuevo no empeora; protege los casos con vblanks perdidos).
- 60 fps, 16 Mbps: captured 65,0-65,2, encoded 59,9-60,0, repeated 0,6-0,7, slow 0, skipped 0 tras el arranque.
- Clip de 60 s a 120 fps (ffprobe): `r_frame_rate=120/1`, 7126 frames en 59,383 s (= 120,0 fps exactos), audio AAC 59,347 s (diferencia 36 ms). A 60 fps: 3554 frames en 59,233 s, audio 59,177 s (56 ms). La diferencia no crece con el fps ni indica deriva (0,06 %); es la cola del audio al guardar (el último chunk WASAPI llega después del último frame). Sin la deriva de 0,4 s supuesta.
- Duración del replay máxima 1 minuto (el producto solo guarda clips de hasta 1 min): la UI ofrece 15 s / 30 s / 1 min; `UpdateSettings` rechaza más de 60 s y un `config.toml` con más se recorta a 60 al cargar.
