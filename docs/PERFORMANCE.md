# OtomachiClips — Rendimiento

## Cómo medir con tu juego

`scripts/benchmark.ps1` compara los FPS de tu juego **sin** OtomachiClips (fase A) y **con** el motor grabando (fase B), y lee las estadísticas del motor. No necesitas cargo ni compilar: basta `target\release\otomachi-engine.exe` (o `-Engine <ruta>`).

1. **Descarga PresentMon:** en https://github.com/GameTechDev/PresentMon/releases baja el `.exe` de consola (`PresentMon-x.y.z-x64.exe`). Guárdalo en la carpeta `scripts\` del proyecto (o en Descargas, o pásalo con `-PresentMonPath`).
2. **Prepara el juego:** ciérralo todo lo que grabe (NVIDIA Instant Replay, Xbox Game Bar). Abre el juego y entra a una escena repetible y con movimiento (no el menú: muchos juegos limitan los FPS en menú o sin foco).
3. **Abre PowerShell como administrador** (clic derecho, "Ejecutar como administrador"): PresentMon lo necesita.
4. **Ejecuta** (se cierra OtomachiClips durante la prueba y se reabre al final; tu `config.toml` y tu biblioteca no se tocan, el motor de prueba usa config y carpeta temporales):
   ```powershell
   cd C:\Users\marti\Documents\otoclips
   .\scripts\benchmark.ps1 -Process "TuJuego.exe" -Fps 120
   ```
   Sin `-Process` detecta el programa que tengas en primer plano tras la cuenta atrás de 10 s. Tras el comando, **vuelve al juego y no cambies de ventana** durante ~2,5 min (A: 60 s, B: 65 s; `-Seconds` cambia A y B es siempre >= 65 s porque el motor escribe sus estadísticas cada 60 s).
5. **Resultado:** tabla en pantalla y en `%USERPROFILE%\Documents\OtomachiClips-bench\<fecha-hora>\resumen.md`, con los CSV de PresentMon y el log de la fase B.

Qué significan los números:
- **FPS medio / Cambio:** cuántos FPS pierde el juego por grabar. Bueno: pérdida <= 5 %.
- **1% low, P95, P99:** los peores frames (tirones). Bueno: P95 y P99 suben poco (< 5 %).
- **Capturados / codificados:** fps reales que entrega la captura y fps que escribe el codificador. Bueno: codificados ≈ el fps pedido (120 ± 1). Capturados puede ser menor si el juego va a menos fps; los huecos se repiten.
- **Encodes lentos:** deben ser 0. **skipped_slots:** deben ser ~0.
- **CPU del motor:** referencia, ~4-5 % de la máquina en pruebas anteriores.

Envía de vuelta la carpeta `<fecha-hora>` (o al menos `resumen.md`) y el nombre del juego. Para probar solo el script, sin juego: `.\scripts\benchmark.ps1 -DryRun` (datos falsos).

## Tiempos por etapa y A/B de prioridad GPU (2026-11-28)

Cada línea `pipeline stats` (una por ventana de 60 s, solo en el log) añade
`wait_p50_ms`/`wait_p99_ms` (espera al siguiente frame de captura, incluido el
sondeo de WGC), `copy_p50_ms`/`copy_p99_ms` (`copy_to_slot` en la ruta GPU o
`copy_frame` en la CPU) y `encode_p50_ms`/`encode_p99_ms` (conversión BGRA→NV12
más NVENC). Los histogramas son fijos (cubos de 0,5 ms hasta 100 ms y un cubo de
desbordamiento): no asignan memoria por frame y estos valores **no van por IPC**.
`100,00` en un percentil significa ">= 100 ms".

`OTOMACHI_GPU_PRIORITY` está activo por defecto; `"0"` lo desactiva, igual que
`OTOMACHI_GPU_PATH`. Controla tres peticiones: `IDXGIDevice::SetGPUThreadPriority(7)`
en el device D3D11 de captura (el mismo que usa el encoder), prioridad de
planificación GPU del proceso con `D3DKMTSetProcessSchedulingPriorityClass(HIGH)`
(**nunca** `REALTIME`) y MMCSS `"Capture"` en el hilo del pipeline (revertido al
salir). Si alguna falla (por ejemplo, sin privilegios), el motor escribe un
`warn!` una vez y sigue; el arranque registra con `info!` qué se aplicó.

### Comparación A/B real con Fortnite

Mismo escenario de partida, 5 minutos por caso (4-5 líneas `pipeline stats`),
con el motor ya compilado y la variable definida **antes** de arrancarlo:

```powershell
$env:OTOMACHI_GPU_PRIORITY="0"   # sin prioridad
.\target\release\otomachi-engine.exe --config <config.toml> --pipe '\\.\pipe\otomachi-ab' --output-dir <clips> --source monitor:0
# ... 5 min jugando; guarda %APPDATA%\OtomachiClips\logs\engine.log como sin-prioridad.log

$env:OTOMACHI_GPU_PRIORITY="1"   # con prioridad (por defecto)
.\target\release\otomachi-engine.exe --config <config.toml> --pipe '\\.\pipe\otomachi-ab' --output-dir <clips> --source monitor:0
# ... 5 min en la misma escena; guarda el log como con-prioridad.log
```

Compara en cada caso `encoded_fps`, `skipped_slots_per_s` y los nuevos
`wait_p99_ms`, `copy_p99_ms` y `encode_p99_ms` (además de `slow_encodes_per_s`,
que debe seguir en 0). Si `encode_p99_ms` manda, el cuello está en NVENC; si `copy_p99_ms`
o `wait_p99_ms` mandan, el cuello está en la cola de la GPU/DWM. Con el escritorio
en reposo no debe haber cambio: misma CPU del motor (±0,5 %) y mismo
`encoded_fps`. `.\scripts\benchmark.ps1 -DryRun` comprueba solo el script (datos
falsos); para el reposo real usa el motor con cada valor de la variable durante
65 s y compara su CPU con la del mismo barrido.

## Benchmark sintético de juego pesado

`scripts/bench-game-load.ps1` mide la grabación sin depender de un juego real. El ejemplo
`crates/otomachi-capture-win/examples/game_load.rs` abre una ventana D3D11 topmost a pantalla
completa (flip-discard, BGRA) y dibuja un triángulo con un pixel shader compilado en tiempo de
ejecución (`D3DCompile`): fbm/raymarching con `N` iteraciones, cámara que se mueve en cada frame,
detalle fino en toda la pantalla y una zona HUD con un contador decimal que cambia. Reserva además
8 GiB de VRAM (tiles de 64 MiB que se van escribiendo) para parecerse al consumo de un juego pesado.
`Present(0, 0)` va sin vsync; `--fps-cap` limita opcionalmente hasta 240 fps (el techo de Fortnite).

```powershell
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
.\scripts\bench-game-load.ps1                      # 5 escenarios, ~9 min
.\scripts\bench-game-load.ps1 -Scenarios prio-on,prio-off
.\scripts\bench-game-load.ps1 -List
```

El script compila el motor y el ejemplo, calibrando una vez `--load` con `--calibrate` (busca la mayor
carga que mantiene el generador por encima de 155 presents/s, con la GPU al máximo y 8 GiB de VRAM). Cada escenario usa `OTOMACHI_CONFIG`, `OTOMACHI_DB` y
`OTOMACHI_PIPE` propios, config temporal (monitor:0, 1920x1080, 120 o 60 fps, 60 Mbps, H.264,
replay 15 s, audio del sistema), 5 s de calentamiento, 75 s de grabación y dos `SaveReplay` por IPC.
Escenarios: `prio-on`, `prio-off`, `prio-on-60fps` y `capped-game` (`--fps-cap 144`). Mide una pasada
de 30 s del generador sin motor como referencia. Escribe `resumen.md`, `results.csv`, logs y clips en
`%TEMP%\otoclips-bench\<fecha-hora>`. No toca `%APPDATA%\OtomachiClips` ni la carpeta de vídeos;
mata los procesos que lanza y restaura las variables de entorno aunque falle.

### Resultado 2026-11-28 (RTX 3060, 143 Hz, calibración `load=256`)

El generador solo (30 s) presentó **112,1 fps**, con **91,9 %** del contador
`\GPU Engine(*engtype_3D)\Utilization Percentage` de su PID y ~98-99 % de GPU global
(`nvidia-smi`), con **≈ 9,3 GB de VRAM** ocupados (8 GiB reservados por el ejemplo). Con el motor
grabando, el generador cae a ~105 fps y su contador 3D baja a 27-44 % porque el motor usa el resto
de la GPU. `resumen.md` y `results.csv` en `%TEMP%\otoclips-bench\20261128-180724\`.

| Escenario | capturados | codificados | skipped/s | lentos/s | wait p99 | copy p99 | encode p99 | kbps | fps juego | GPU3D % | frames clip | fps clip | huecos | hueco máx | dup |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| prio-on | 97,4 | 101,5 | 12,67 | 2,07 | 3,5 | 0 | 18,5 | 50861 | 105,1 | 29,5 | 1615 | 103,68 | 156 | 33,3 ms | 122 |
| prio-off | 98,5 | 101,4 | 12,98 | 1,63 | 4,0 | 0 | 18,5 | 50858 | 104,9 | 27,0 | 1575 | 102,99 | 161 | 33,3 ms | 74 |
| prio-on-60fps | 66,5 | 60,0 | 0 | 0 | 23,5 | 0 | 19,5 | 60492 | 106,3 | 43,5 | 895 | 60,00 | 0 | 0 | 37 |
| capped-game (144) | 97,6 | 100,0 | 13,86 | 2,58 | 4,5 | 0 | 18,5 | 50261 | 104,9 | 0,5 | 1561 | 101,41 | 189 | 33,3 ms | 75 |

Lectura de aquella pasada (encoder síncrono estricto): con contenido difícil a 120 fps el pipeline
no sostenía 120 (101,5 codificados, 12,67 skipped/s, p99 de encode 18,5 ms). Aquella medición motivó
el pipelining de ADR-030.

### NVENC con frames en vuelo (2026-11-28)

Mismo banco, con `DEPTH=3` por defecto y `load=184` calibrado para que el juego solo presentara
154 fps (142 fps con el motor grabando; GPU global 98-99 %, contador 3D del PID hasta 89,8 %).
A/B entre `OTOMACHI_NVENC_DEPTH=1` (comportamiento anterior) y el valor por defecto:

| Escenario | capturados | codificados | repeated | dropped | skipped/s | lentos/s | wait p50/p99 | copy p99 | encode p50/p99 | kbps | juego fps | clip frames | huecos |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| depth1-120 | 136,8 | 118,8 | 0,3 | 18,4 | 0,78 | 0,28 | 0 / 5 | 0 | 6,5 / 13,5 | 59729 | 142,4 | 1789 | 5 |
| depth3-120 | 139,1 | 119,6 | 0,7 | 20,2 | 0,25 | 0 | 6,5 / 15 | 0 | 0 / 4 | 60085 | 142,4 | 1868 | 4 |

**Criterio:** `depth3-120` cumple (119,6 codificados ≥ 118, 0,25 skipped < 1, juego 142,4 ≥ 135).
Frente a `depth1`, los encodes lentos desaparecen (0,28 → 0), el p99 de encode baja de 13,5 a 4 ms y
los skipped se reducen un 68 %. El `wait p50` de 6,5 ms en depth3 es el pacer esperando al siguiente
frame, no una cola bloqueada: en depth1 el encode consumía ese tiempo y por eso el wait daba 0. El
p99 de `wait` sube a 15 ms por la contención con el generador, pero `copy` sigue en 0 y ya no es el
cuello. Con prioridad GPU (prio-on) se obtuvieron 119,0 codificados y 0,6 skipped, frente a 119,6 y
0,23 sin prioridad: la diferencia está dentro del ruido de una sola pasada por escenario. A 60 fps
sigue habiendo 60,0 codificados con 0 skipped. `resumen.md`/`results.csv`:
`%TEMP%\otoclips-bench\20261128-190022\`.

**Memoria** (`scripts/measure-engine-memory.ps1 -Scenarios 2-real`, bytes privados con el búfer lleno):
178,2 MB antes del pipelining → **193,7 MB** después (+15,5 MB). Además de las 2 texturas NV12
extra (~6 MB) están los 3 bitstreams de salida y el estado de mapeo por ranura. Pico 196,5 MB.
Coste: 2 frames de retraso de salida (ADR-030). No se hicieron cambios en el productor de load ni en
el pipeline más allá del descarte en pausa.

## Metodología anterior (spec §14, fases A-D)

El script antiguo medía 4 fases (A sin motor, B motor en `Ready`, C replay activo, D replay + `SaveReplay` cada 10 s) con CPU/RAM/Video Encode de la GPU; está en el historial de git. Las tablas de resultados de abajo vienen de él.

| Fase | Qué mide |
|---|---|
| A | Sistema sin OtomachiClips |
| B | Motor arrancado, replay parado (`Ready`, captura en pausa) |
| C | Replay activo (`Capturing`) |
| D | Replay activo + `SaveReplay` de 10 s cada 10 s |

Por fase: CPU del motor (% de la máquina completa, desde `TotalProcessorTime`), working set medio y máximo, utilización media del motor *Video Encode* de la GPU (contador `\GPU Engine(*engtype_VideoEncode)`) y latencia de `SaveReplay` (ida y vuelta por IPC).
PresentMon 2.6.0 (consola, firmado por Intel, de GitHub `GameTechDev/PresentMon`) se guarda en `target\tools\` (no versionado). Con él, el informe añade FPS medio, frametime P50/P95/P99 y 1 % low por fase.

## Resultado 2026-11-23 (sin juego)

- Equipo: Intel i5-11400F (12 hilos), NVIDIA RTX 3060 (driver 32.0.16.2124), 15.9 GB RAM, Windows build 26300.
- Configuración: `monitor:0` 1920×1080, 60 fps, 16 Mbps, replay 60 s, audio loopback AAC.
- Encoder efectivo: `NVIDIA H.264 Encoder MFT`, hardware, asíncrono (reportado por IPC en `EngineStatus.encoder`).
- Contenido: escritorio mayormente estático. 60 s por fase, una ejecución.

| Fase | CPU motor % | RAM media MB | RAM máx MB | Video Encode % |
|---|---|---|---|---|
| A | – | – | – | 0 |
| B | 0.04 | 47 | 47 | 0 |
| C | 3.45 | 78 | 142 | 10.6 |
| D | 3.43 | 75 | 91 | 10.8 |

- `SaveReplay` de 10 s: 13–25 ms (6 guardados), sin detener la captura. Cada clip ≈ 5 MB `.mp4` + 5 MB `.clip`.
- La pausa en `Ready` elimina el trabajo de captura y codificación (B frente a C).

## Resultado 2026-11-23 con Fortnite (ejecución no válida para impacto en FPS)

Mismo equipo, `FortniteClient-Win64-Shipping.exe`, `monitor:0`, 120 s por fase, PresentMon 2.6.0.

| Fase | CPU motor % | RAM media MB | RAM máx MB | Video Encode % | FPS medio | P50 ms | P95 ms | P99 ms | 1 % low |
|---|---|---|---|---|---|---|---|---|---|
| A | – | – | – | 11.3 | 69.4 | 8.65 | 33.94 | 34.71 | 24.3 |
| B | 0.04 | 33 | 49 | 0 | 71.2 | 8.67 | 33.99 | 34.81 | 28.0 |
| C | 4.49 | 154 | 209 | 11.2 | 124.4 | 6.82 | 12.73 | 33.81 | 26.7 |
| D | 4.27 | 145 | 177 | 11.1 | 118.0 | 7.37 | 12.36 | 33.87 | 28.1 |

Válido:
- Coste del motor con el juego: 4.3–4.5 % de CPU, 145–154 MB de RAM (máx 209 MB), NVENC, 12 clips guardados en 28–93 ms sin errores.

No válido (no comparar FPS entre fases):
- En A y B el juego estuvo limitado a ~30 fps buena parte del tiempo (en A, del segundo 70 al 120 el 100 % de los frames tarda > 25 ms; 23–24 % en A/B frente a 4 % en C/D). Causa más probable: el juego sin foco o en menú. Por eso C sale "más rápido" que A.
- En A, sin OtomachiClips, el motor Video Encode de la GPU ya estaba al 11.3 %: otro grabador (p. ej. NVIDIA Instant Replay o grabación en segundo plano de Xbox Game Bar) estaba activo y contamina la medida.

Para repetir: desactivar otros grabadores, misma escena estática (p. ej. modo Creativo quieto), `-StartDelay 15` y volver al juego antes de que empiece la fase A.

## Resultado 2026-11-23 con Fortnite en el lobby (válido)

Mismo equipo; Fortnite en primer plano en el lobby (sin `-StartDelay`), 120 s por fase, NVIDIA Instant Replay activado igual en todas las fases (no usó el encoder en el lobby: Video Encode 0 % en A y B).

| Fase | CPU motor % | RAM media MB | RAM máx MB | Video Encode % | FPS medio | P50 ms | P95 ms | P99 ms | 1 % low |
|---|---|---|---|---|---|---|---|---|---|
| A | – | – | – | 0 | 217.1 | 4.18 | 5.19 | 32.73 | 29.7 |
| B | 0.04 | 9 | 49 | 0 | 237.7 | 4.17 | 4.97 | 5.46 | 150.3 |
| C | 4.47 | 163 | 215 | 10.7 | 238.3 | 4.18 | 5.15 | 5.63 | 161.0 |
| D | 4.60 | 152 | 175 | 10.7 | 237.3 | 4.18 | 5.17 | 5.65 | 150.9 |

- La referencia es **B**: A está contaminada (primeros 20 s a 147 fps mientras se volvía al juego; 1.2 % de frames > 25 ms).
- **FPS:** sin pérdida medible (B 237.7 → C 238.3 → D 237.3). El juego está limitado a ~240 fps en el lobby, así que una pérdida pequeña quedaría oculta por el límite.
- **Frametime:** P95 +3.6 % (4.97 → 5.15 ms) y P99 +3.1 % (5.46 → 5.63 ms) con replay activo. Dentro del objetivo de §14 (P95 < +5 %).
- **Motor:** 4.5–4.6 % CPU, 152–163 MB RAM (máx 215 MB), NVENC al 10.7 %; 12 `SaveReplay` en 60–72 ms sin errores ni caída de FPS en D.

## Pendiente / limitaciones

- **Partida real sin límite de FPS:** no medido. El lobby es carga baja y está limitado a ~240 fps.
- Una sola ejecución por fase: sin desviación entre ejecuciones.
- Contenido estático: el bitrate real y la carga del encoder serán mayores con un juego en movimiento.
- Tasa de frames reales: el motor registra cada 60 s `pipeline stats` (`captured_fps` reales de WGC, `encoded_fps`, repeticiones, descartes, encodes lentos, kbps) y el script lo copia al informe. Con el escritorio quieto (2026-11-23): `captured_fps=0.0`, `encoded_fps=59.9`, 0 encodes lentos, 7 Mbps. Falta medirlo con un juego en movimiento antes de decidir la ruta GPU sin copias.
- El 3.4 % de CPU en C/D incluye la copia GPU→CPU y la conversión BGRA→NV12 en CPU (sin zero-copy).

## Memoria del motor (2026-11-27)

Medición solo, sin cambios de producto. `scripts/measure-engine-memory.ps1` arranca
`target\release\otomachi-engine.exe` con config, biblioteca y pipe desechables (`OTOMACHI_CONFIG`,
`OTOMACHI_DB`, `OTOMACHI_PIPE` y `--config`, `--output-dir`, `--pipe`), siempre con `monitor:0`
(1920×1080, 60 fps, 16 Mbps configurados, replay 60 s, audio loopback salvo el escenario 3). Muestras
a t ≤ 4 s (`arranque`, antes de que arranque el pipeline), t ≈ 30 s y con el búfer lleno (replay + 15 s;
`buffer_usage_percent = 100` en todos los reales). Un solo barrido por escenario, escritorio estático:
el bitrate real de `pipeline stats` fue 3,2–8,1 Mbps en ese barrido, no 16 (en repeticiones del
escenario 2 subió a 11,6 y 12,2 Mbps, con 265 y 276 MB de bytes privados respectivamente: el contenido
del escritorio cambia el resultado).

**Métricas de la tabla** (MB = MiB): `WS privado` = `WorkingSetPrivate` del contador
`Win32_PerfFormattedData_PerfProc_Process`; `Bytes privados` = `PrivateMemorySize64` de `Get-Process`;
`Commit` = `PageFileUsage × 1024` de `Win32_Process` (coincide con bytes privados en todos los casos);
`WS total` = `WorkingSet64` (incluye páginas compartidas). Hilos y handles de `Get-Process`. El búfer se
estima con `kbps × 1000 / 8 × segundos` de `pipeline stats` y se contrasta guardando el replay completo
por IPC; `GetEngineStatus` no expone `total_bytes`.

| Escenario | WS privado arr / 30 s / lleno | Bytes privados arr / 30 s / lleno | Commit arr / 30 s / lleno | WS total arr / 30 s / lleno | Hilos arr / 30 s / lleno | Handles arr / 30 s / lleno |
|---|---|---|---|---|---|---|
| 1 `--simulated` | 1,9 / 3,9 / 5,7 | 0,5 / 4,6 / 6,6 | 2,7 / 4,6 / 6,6 | 2,6 / 12,0 / 14,0 | 1 / 17 / 14 | 38 / 151 / 151 |
| 2 real (NVENC SDK) | 40,0 / 31,9 / 61,7 | 0,5 / 191,3 / 217,8 | 2,1 / 191,3 / 217,8 | 2,6 / 37,6 / 67,8 | 1 / 35 / 30 | 39 / 585 / 578 |
| 3 real `--no-audio` | 29,9 / 64,3 / 95,8 | 0,5 / 189,8 / 221,6 | 2,2 / 189,8 / 221,6 | 2,6 / 103,8 / 135,6 | 1 / 30 / 28 | 40 / 471 / 468 |
| 4 `OTOMACHI_NVENC_SDK=0` (MFT) | 22,7 / 23,5 / 63,4 | 0,5 / 178,9 / 207,9 | 0,6 / 178,9 / 207,9 | 2,6 / 28,2 / 69,6 | 1 / 37 / 32 | 40 / 616 / 611 |
| 5 `OTOMACHI_GPU_PATH=0` (CPU) | 47,2 / 101,1 / 129,1 | 0,5 / 176,6 / 205,2 | 2,3 / 176,6 / 205,2 | 2,6 / 149,3 / 177,9 | 1 / 45 / 41 | 40 / 689 / 687 |
| 6 replay 300 s (ver nota) | 39,8 / 41,6 / 50,9 | 0,5 / 197,0 / 210,5 | 2,1 / 197,1 / 210,5 | 2,6 / 47,1 / 57,9 | 1 / 34 / 30 | 40 / 582 / 579 |
| 7 encoder software | 13,5 / 59,9 / 85,9 | 0,5 / 278,9 / 297,1 | 0,5 / 278,9 / 297,1 | 2,6 / 63,3 / 90,0 | 1 / 48 / 44 | 40 / 673 / 673 |

| Escenario | `EngineStatus.encoder` | Búfer lleno | kbps reales | Búfer estimado 60 s | Clip `.mp4` guardado | Pico bytes privados |
|---|---|---|---|---|---|---|
| 1 `--simulated` | – | 50,5 % | – | – | 3,7 | 7,9 |
| 2 real | NVENC SDK H.264 | 100 % | 5404 | 38,7 | 42,4 | 221,3 |
| 3 `--no-audio` | NVENC SDK H.264 | 100 % | 8060 | 57,7 | 54,5 | 221,6 |
| 4 MFT | NVIDIA H.264 Encoder MFT | 100 % | 6430 | 46,0 | 49,9 | 212,0 |
| 5 CPU | NVIDIA H.264 Encoder MFT | 100 % | 7673 | 54,9 | 51,0 | 209,6 |
| 6 replay 300 s | NVENC SDK H.264 | 100 % | 6700 | 47,9 | 32,8 | 224,6 |
| 7 software | H264 Encoder MFT | 100 % | 3198 | 22,9 | 28,0 | 302,1 |

**Escenario 6 no válido como se pidió:** el producto limita el replay a 60 s tanto al cargar config
(`crates/otomachi-common/src/config.rs:286`, `min(60)`) como por IPC
(`apps/otomachi-engine/src/service.rs:1248`, rango 5–60). El log dice `replay capture started ...
duration_s=60` aunque `config.toml` contenga 300. Por tanto `6 − 2` no mide el crecimiento del búfer:
la diferencia (-7,3 MB de bytes privados) es ruido de muestreo/bitrate (6700 frente a 5404 kbps).
Analíticamente, un replay de 300 s a 5404 kbps retendría ≈ 193 MiB de video en vez de ≈ 39 MiB, pero
**no hay medida** porque no se puede configurar sin cambiar código. Sí se comprobó la dependencia con el
bitrate: un segundo barrido del mismo escenario (también 60 s) registró 11582 kbps, un clip de 106,7 MB
y 265,2 MB de bytes privados (pico 277,7 MB), es decir +47,4 MB frente a 5404 kbps, en línea con
(11582 − 5404) kbps × 60 s / 8 ≈ 44 MB.

### Desglose del escenario 2 con el búfer lleno

VMMap no está instalado en esta máquina. Se usó `Get-Process`, los contadores del proceso
(`\Process(...)\Working Set - Private` / `Bytes privados`, bajo el nombre localizado `\Proceso(...)`)
y `VirtualQueryEx` para agrupar páginas confirmadas por tipo. No se puede separar Heap de Private Data
ni Shareable como hace VMMap.

| Concepto | Valor | Métrica / origen |
|---|---|---|
| Bytes privados = commit | 217,8 MB | `PrivateMemorySize64` = `PageFileUsage` |
| Working set privado | 61,7 MB | `WorkingSetPrivate` |
| Working set total | 67,8 MB | `WorkingSet64` (incluye DLLs compartidas) |
| `MEM_PRIVATE` confirmado | 184,8 MB | `VirtualQueryEx` (heap + datos + texturas D3D/NVENC) |
| `MEM_IMAGE` confirmado | 301,4 MB | `VirtualQueryEx` (páginas de DLL, compartibles) |
| `MEM_MAPPED` confirmado | 12,3 MB | `VirtualQueryEx` (archivos mapeados, compartibles) |
| Espacio reservado | 6,17 GB | `VirtualQueryEx` (direcciones, **no** RAM) |
| Regiones / hilos / handles | 1100 / 30 / 578 | `VirtualQueryEx`, `Get-Process` |

En una repetición del escenario 2 con el búfer lleno, los contadores del proceso dieron
`Working Set - Private` = 150,9 MB, `Private Bytes` = 276,4 MB, `Pool Nonpaged Bytes` = 31 KB y
`Pool Paged Bytes` = 762 KB: la memoria no residente no está en los pools del kernel.

### Por qué las cifras no cuadran

- `docs/PERFORMANCE.md` (145–163 MB de media, 215 MB de máx.) usa **working set** según su propia
  metodología (§ "Metodología anterior"). Con escritorio estático el working set del motor es
  **53–74 MB** de media (escenario 2: 67,8 MB lleno), así que **no se reproduce** esa media: dependía de
  la escena (juego en movimiento) y/o de otra versión. Su máximo de 215 MB, en cambio, coincide con
  el **pico de bytes privados** actual (221,3 MB), lo que indica que la tabla antigua mezclaba métricas
  o contabilizaba un pico de commit, no un pico de working set.
- `docs/adr/029-ui-winui3.md:97` (~410–420 MB "del motor") **no se reproduce** con esta configuración:
  el motor real mide **217,8 MB de bytes privados / commit** y **67,8 MB de working set**. La cifra del
  ADR correspondería a otra métrica (p. ej. `MEM_PRIVATE` + `MEM_IMAGE` = ~486 MB de commit total,
  incluyendo DLLs compartidas) o a otra configuración (un replay mucho más largo), **no a una regresión
  actual**: el consumo medido está muy por debajo de 410 MB.
- Bytes privados crecen mucho antes de que el búfer se llene (191 MB a los 30 s, 218 MB lleno): la
  mayoría del coste es fijo desde que arranca el pipeline, no crece con la ventana de replay.

### Los 3 consumidores más grandes (por bytes privados, escenario 2)

1. **Captura + codificación y sus superficies GPU/MF/NVENC: ≈ 168 MB.** Es `217,8 − 6,6` (escenario 1)
   menos ≈ 39 MB de búfer y ≈ 4 MB de audio. Evidencia: `MEM_PRIVATE` confirmado de 184,8 MB;
   `GpuConverter` mantiene `POOL_SIZE = 12` texturas NV12 (`crates/otomachi-encoder-win/src/gpu.rs:38`,
   ≈ 38 MB a 1080p), WGC usa `FRAME_POOL_SIZE = 4` frames BGRA
   (`crates/otomachi-capture-win/src/lib.rs:78`, ≈ 33 MB) y hay 2 staging NV12 (≈ 6 MB). El SDK NVENC
   añade 9,9 MB (2 − 4) y la ruta CPU *reduce* 12,6 MB de commit (5 − 2) pero aumenta el WS privado en
   67,4 MB por las copias BGRA/NV12 en heap. El encoder software añade 79,3 MB (7 − 2).
   - *Hipótesis (no implementada):* reducir el anillo NV12 al mínimo seguro medido con
     `skipped_slots`/`slow_encodes` en vez de 12, compartir un único device y pool de texturas entre
     WGC y el encoder (ya se hace en la ruta GPU), liberar samples de MF en cuanto se entregan y
     reutilizar el mismo staging para la miniatura (ahora lee un frame cada 2 s).
2. **Búfer de replay de paquetes comprimidos: ≈ 39 MB** a 5404 kbps × 60 s; el clip completo pesa
   42,4 MB. Evidencia: `kbps` de `pipeline stats`, `total_bytes` en
   `crates/otomachi-replay/src/lib.rs:196-249` y `replay_capacity = (60+1) × 60` paquetes en
   `apps/otomachi-engine/src/service.rs:1716-1723`. A 300 s serían ≈ 193 MB si el límite lo permitiera.
   - *Hipótesis:* almacenar los paquetes en un arena contiguo (o un archivo temporal mapeado para las
     muestras más antiguas) en vez de un `Vec<u8>` por paquete, y deduplicar frames repetidos —con
     `captured_fps=37,5` frente a `encoded_fps=60,0` hay ≈ 25 fps repetidos— antes de contabilizarlos.
3. **Audio y estado del proceso: ≈ 4 MB de bytes privados** (2 − 3), con 30 hilos y 578 handles.
   Evidencia: la pista AAC del escenario 2 (`replay_capacity` de audio usa
   `AAC_FRAMES_PER_SECOND_MAX`) y el delta de bytes privados entre 2 y 3. Si se cuenta el commit total
   en vez de bytes privados, el consumidor dominante sería `MEM_IMAGE` (301,4 MB de DLLs compartidas),
   que no es coste privado y explica por qué el working set (67,8 MB) es tres veces menor que los bytes
   privados (217,8 MB).
   - *Hipótesis:* cargar NVENC/Media Foundation bajo demanda solo cuando haya un primer frame, unificar
     el ticker y el servidor IPC en menos hilos, y recortar el working set cuando el búfer esté lleno
     (`EmptyWorkingSet`), sin tocar la configuración ni los valores por defecto.

- **Anillo NV12 (2026-11-27):** el MFT hardware asíncrono mantiene `POOL_SIZE = 12`; NVENC SDK y `Nv12Readback` usan `SYNC_POOL_SIZE = 1` (sin buffers en vuelo: `frameIntervalP=1`, `lookaheadDepth=0`, map/encode/unmap en la misma llamada y copia a staging en el mismo contexto). Antes → después, 2 pasadas por escenario, bytes privados con el búfer lleno (y, entre paréntesis, normalizados restando `kbps × 60 / 8` para quitar el ruido del bitrate del escritorio): 2-real 224,4/267,4 → 196,1/172,0 MB (174,5 → 126,4 MB, −48 MB); 4-mft, control que sigue con 12, 231,4/259,5 → 256,7/201,3 MB (168,4 → 168,1 MB, sin cambio); 7-software 313,4/318,2 → 267,8/251,6 MB (275,3 → 233,7 MB, −42 MB). `slow_encodes` 0,00 en todas salvo 0,05 en una pasada anterior del control; `encoded_fps` 59,8–60,0 antes y 59,9–60,0 después. Las texturas estaban en memoria del proceso, no solo en VRAM.

Para repetir: `.\scripts\measure-engine-memory.ps1` (los 7 escenarios, ~16 min) o
`.\scripts\measure-engine-memory.ps1 -Scenarios 2-real,3-no-audio`. Los CSV y logs quedan en
`%TEMP%\otoclips-mem\<escenario>\`.
