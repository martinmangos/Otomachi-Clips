# OtomachiClips — Rendimiento

## Metodología (spec §14)

Script: `scripts/benchmark.ps1` (motor en release, con configuración, pipe y carpeta de clips temporales).

| Fase | Qué mide |
|---|---|
| A | Sistema sin OtomachiClips |
| B | Motor arrancado, replay parado (`Ready`, captura en pausa) |
| C | Replay activo (`Capturing`) |
| D | Replay activo + `SaveReplay` de 10 s cada 10 s |

Por fase: CPU del motor (% de la máquina completa, desde `TotalProcessorTime`), working set medio y máximo, utilización media del motor *Video Encode* de la GPU (contador `\GPU Engine(*engtype_VideoEncode)`) y latencia de `SaveReplay` (ida y vuelta por IPC).
Con `-GameProcess <exe> -PresentMon <ruta>` también graba los frametimes del juego en cada fase (CSV de PresentMon).

```powershell
cargo build --release -p otomachi-engine
.\scripts\benchmark.ps1 -Seconds 60
# Como administrador (PresentMon lo exige, o pertenecer a "Performance Log Users"), con el juego abierto:
.\scripts\benchmark.ps1 -Seconds 120 -GameProcess "juego.exe" -PresentMon ".\target\tools\PresentMon-2.6.0-x64.exe"
```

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
