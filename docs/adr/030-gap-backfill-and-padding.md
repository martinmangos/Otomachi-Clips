# ADR-030: relleno de huecos por tiempo de captura y recorte del relleno CBR

- **Fecha:** 2026-11-27
- **Estado:** Aceptado e implementado. Amplía [ADR-026](026-capture-pacing-and-gpu-path.md) y [ADR-027](027-capture-120-fps.md).

## Contexto

Pruebas en una laptop con gráfica integrada: Lenovo, i5-1335U, Intel UHD, 1920×1200 a 60 Hz,
Windows 11, enchufada, plan «Equilibrado», H.264 por Quick Sync con la ruta GPU.

1. Con el escritorio normal el motor daba **46-50 fps** de 60, con 5-8 huecos saltados por segundo
   (`skipped_slots_per_s`) y `repeated_fps` 0. Un clip de prueba salió a ~47 fps.
2. El **84 %** de un `.clip` del escritorio (33,7 de 39,9 MB) eran rachas de ceros.

## Causa de los huecos

- `SystemRelativeTime` de WGC es la hora del refresco que **mostrará** el frame: los frames llegaban
  unos 10 ms **antes** de su propia marca de tiempo (medido: edad de −4 a −11 ms).
- La repetición se programaba con el reloj, en `due + slack`; a 60 Hz `slack` es 25 ms (ADR-027).
- El marcapasos resincroniza (salta huecos) cuando un frame tiene `pts >= due + 1,5 × intervalo`,
  que a 60 fps también son 25 ms.
- Sin margen entre los dos plazos y con los frames adelantados, el frame que seguía a un hueco ganaba
  siempre a la repetición. El hueco se perdía.

Descartado con medidas: la resolución del temporizador (la espera de 2 ms tardaba 3,6 ms de media),
el tiempo de encode (~2 ms de media) y un primer frame antiguo (edad entre −0,6 y 8 ms).

La simulación de ADR-027 solo generaba entregas posteriores a la marca de tiempo; con 10 ms de
adelanto reproduce el fallo (48,5 fps y 688 huecos en 60 s).

## Decisión

1. **El relleno de huecos se decide con las marcas de tiempo, no con el reloj.** Antes de aceptar un
   frame, mientras `FramePacer::hole_before(pts)` dé un hueco, el pipeline codifica ahí el frame
   anterior. Cuenta como repetición.
   - Tope `MAX_BACKFILL` = 8 huecos por frame. Un hueco mayor es una parada real y la rejilla
     resincroniza, sin ráfagas a un encoder atrasado.
   - La repetición por reloj se mantiene para una fuente quieta.
   - **Solo se rellena si sobra tiempo** (`can_backfill`): la media móvil del encode (1/8 por frame)
     debe dejar libre más de medio intervalo, y un mismo hueco no puede gastar más de un intervalo.
     Sin esta regla, un encoder lento (ruta CPU en una build debug) entraba en espiral: cada frame
     disparaba hasta 8 encodes, se atrasaba más y abría más huecos. Un pico aislado no la activa.
2. **Ruta GPU:** `WgcCapture` conserva la textura anterior (`previous_gpu_frame`), porque el frame
   nuevo ya está copiado cuando se descubre el hueco. Cuesta una textura BGRA más en VRAM
   (~9 MB a 1920×1200). Un fallo de encode al rellenar usa el mismo respaldo a CPU que el camino
   normal (`fall_back_to_cpu`).
3. **Recorte del relleno:** en H.264 y HEVC el encoder copia la salida sin los ceros finales
   (`trailing_zero_8bits`; un NAL nunca termina en cero). AV1 usa OBU y no se toca.
   El muxer MP4 ya los quitaba, así que el MP4 no cambia; ahora tampoco ocupan RAM ni disco en el
   `.clip`.

Sin cambios en IPC, `clips.db`, el formato `.clip` ni los traits.

## Alternativas

- **Bajar `slack`:** deja el resultado dependiendo del adelanto y el jitter de entrega de cada equipo.
- **Subir el umbral de resincronización:** estampa frames reales cada vez más lejos de su hora.
- **Pasar el control de tasa a VBR:** cambia la calidad y depende de cada MFT; el recorte no.

## Medido después

| Escenario (60 fps, 16 Mbps) | Antes | Después |
|---|---|---|
| Escritorio normal, primer minuto con arranque | 46-50 fps, 0 repeticiones | 58,7-59,6 fps, 9-14 repeticiones/s |
| Clip de 30 s del escritorio | ~47 fps | 1790 frames en 29,83 s (`avg_frame_rate=60/1`) |
| `flip_source irregular` (45 presents/s), segundo minuto | no medido (primer minuto: 56,5) | **60,0 fps, 0 huecos** |
| Rachas de 64+ ceros en el `.clip` | 84 % | 0 % |
| RAM del motor, `flip_source irregular`, 2 min | 346 MB (con el relleno de huecos, sin el recorte) | 242 MB |
| CPU del motor, misma prueba (un núcleo) | 24,7 % | 19,6 % |

La primera línea de estadísticas de cada arranque incluye los huecos de crear el encoder
(0,3-0,7 por segundo de media en ese minuto).

- Modo nuevo `irregular` de `flip_source`: gris oscuro casi fijo, sin parpadeo.
- Respaldo a CPU (`gpu_fallback_real`) en release en esta laptop: huecos de 3-5 frames al cambiar,
  igual antes y después de este cambio (10 corridas de cada uno). Los casos que arrancan en CPU
  superan el límite de 2 frames calibrado en el escritorio NVIDIA; el gate corre en debug, donde ese límite no
  se comprueba. El test esperaba 4 s fijos y fallaba 18 de 20 veces en debug con el pipeline
  anterior; ahora espera a tener lo que comprueba (15 de 15).
- No verificado: AMD y NVIDIA con este cambio, 120 fps en esta laptop (pantalla de 60 Hz), un juego real.
