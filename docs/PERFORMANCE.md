# OtomachiClips — Rendimiento

Para comparar versiones de forma repetible y revisar los clips, sin juego ni administrador, está el [banco de pruebas](../benchmarks/README.md) (ADR-035).

La auditoría de producción usa el [inventario de recursos](testing/resource-ownership.md), la [matriz de cualificación](testing/production-reliability.md) y las [referencias técnicas](research/production-performance-2026-12-03.md).

El [informe de ingeniería del 3 de diciembre de 2026](testing/production-hardening-report.md) registra la línea base reproducida, la prueba de contención de SQLite, comparativas de memoria, la verificación multimedia y el alcance de la cualificación.

## Memoria de Instant Replay

El tamaño del video comprimido depende de lo que entregue el codificador. A 16 Mbit/s sostenidos, 60 s ocupan unos 120 MB decimales de video, además de audio, índices, texturas y memoria del proceso. La duración y el número de paquetes del replay están acotados. `replay_mode` figura en la configuración, pero el motor todavía almacena los paquetes en RAM.

El codificador crea superficies NV12 al necesitarlas y da prioridad a las que Media Foundation ya devolvió. Cada superficie de 2560 × 1440 requiere aproximadamente 5,3 MiB antes de la alineación del controlador. Sigue habiendo hasta 12 plazas para los codificadores que retienen más cuadros. Windows Graphics Capture mantiene su propio pool de cuadros BGRA.

Las miniaturas de clips y las vistas previas de otras fuentes muestrean directamente las filas BGRA de la textura de lectura. Esto evita el vector temporal de 14,06 MiB por cuadro de 2560 × 1440 o 31,64 MiB a 3840 × 2160. Se conserva la misma reducción y la transferencia existente a la textura de lectura. [Map de Direct3D](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-id3d11devicecontext-map)

Para distinguir retención de una fuga, compara los bytes privados y el *working set* en la misma máquina y con la misma carga. El primero mide memoria privada comprometida y el segundo mide páginas residentes, incluidas las compartidas. Mira si los bytes privados se estabilizan después de llenar el replay y repetir los guardados. Repite también los cambios de fuente y los ciclos de pausa y reanudación. El [banco de duración prolongada](../benchmarks/README.md) registra ambas métricas, los hilos y los identificadores abiertos. [Contadores de memoria de Windows](https://learn.microsoft.com/en-us/windows/win32/memory/memory-performance-information)

Con `RUST_LOG=info`, el motor escribe `replay resources` y `process resources` cada 30 s en `engine.log`. Registra el tamaño del video actual, el audio, el video retirado y la retención adicional de una exportación. Si esas cifras se estabilizan mientras los bytes privados siguen subiendo durante varios ciclos, VMMap ayuda a distinguir heap, pilas, imágenes mapeadas y otras reservas. [VMMap](https://learn.microsoft.com/en-us/sysinternals/downloads/vmmap)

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

- Equipo: Intel i5-11400F (12 hilos), GPU NVIDIA de escritorio (driver 32.0.16.2124), 15.9 GB RAM, Windows build 26300.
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
