# ADR-045: ¿grabar con la otra GPU?

- **Fecha:** 2026-11-29
- **Estado:** Medido en una laptop híbrida (Intel UHD + RTX 4070) con la carga en la Intel. Las dos rutas se descartan y **la app no cambia**. Con la carga en la NVIDIA la medición quedó incompleta.
- **Relación:** sigue a [ADR-044](044-cost-by-stage.md), donde codificar fue cerca de un tercio del coste y frenaba el dibujo de la carga; usa la ruta de [ADR-031](031-hardware-encoding-by-adapter.md).

## Rutas probadas

| Condición | Captura y conversión | Codificación | Cómo cruzan los píxeles |
|---|---|---|---|
| D (la app) | Intel | Quick Sync | no cruzan |
| `HighAll` | NVIDIA | NVENC, con texturas | Windows lleva cada cuadro capturado a la NVIDIA |
| `Split` | Intel | NVENC, desde memoria | la app lee el NV12 a memoria del sistema, con un cuadro de retraso para no esperar |

Los MFT de NVIDIA solo se activan si el proceso corre en la GPU de alto rendimiento ([ADR-031](031-hardware-encoding-by-adapter.md), punto 2). Se comprobó de nuevo: el motor normal recibe `0x8000FFFF` en los tres códecs. Para medir, una compilación solo del banco (`bench-high-performance-gpu`) exporta `NvOptimusEnablement` y `AmdPowerXpressRequestHighPerformance`. No cambia ningún ajuste de Windows, y la app no se compila así. Con esa compilación, `--diagnose-encoders` (1080p60, cuadros sintéticos) da H.264 en NVENC a 405 fps con texturas y 314–316 fps desde memoria.

La GPU se elige con la preferencia de Windows (alto rendimiento o ahorro de energía), no por fabricante ni modelo. `Split` tiene una prueba que compara el color leído con la conversión en CPU.

## Carga en la Intel

`benchmarks/scenarios/gpus-igpu.toml`: carga sin límite a 1080p, 6 parejas, 30 s medidos, orden barajado. 24 pruebas, 36 clips validados sin fallos, GPU NVIDIA a 56 °C como máximo. Medianas; las diferencias son pareadas (media, IC 95 %). Los tiempos de cuadro son entre `Present`, no en pantalla (sin PresentMon en esta tanda).

| | A (sin grabar) | D (la app) | `HighAll` | `Split` |
|---|---|---|---|---|
| fps | 154,1 | **136,5** | 128,1 | 128,1 |
| fps frente a D | | | −9,1 [−10,7, −7,8] | −8,6 [−9,3, −7,9] |
| 1 % low (fps) | 127,9 | **111,1** | 64,9 | 101,8 |
| Frame time p99 (ms) | 7,36 | **8,73** | 15,20 | 9,59 |
| GPU por cuadro de la carga, p99 (ms) | 6,46 | 7,70 | 6,47 | 6,77 |
| CPU del motor (% de un núcleo) | | 17,6 | 6,9 | 21,1 |
| Working set máx. (MB) | | 248 | 127 | 204 |

Uso de cada motor de GPU (%), en media:

| | D | `HighAll` | `Split` |
|---|---|---|---|
| Intel 3D: la carga | **95,5** | 83,9 | 85,6 |
| Intel 3D: `dwm.exe` | 3,8 | 13,6 | 3,7 |
| Intel 3D: la app | 0,0 | 0,0 | 10,3 |
| Intel video (codificar + convertir) | 13,7 + 6,1 | — | 0 + 6,0 |
| NVIDIA 3D: `dwm.exe` | — | 27,9 | — |
| NVIDIA codificador / copia | — | 26,5 / — | 25,9 / 13,0 |

- **Codificar en la NVIDIA sí quita el frenazo:** el p99 de GPU de la carga vuelve de 7,70 ms a 6,47, como sin grabar. Eso apoya la hipótesis de ADR-044 de que ese frenazo viene de codificar en la Intel.
- **Mover los píxeles cuesta más que lo que se ahorra.** En `HighAll`, `dwm.exe` pasa del 3,8 % al 13,6 % del 3D de la Intel (inferencia: es la copia entre adaptadores) y el 1 % low cae de 111 a 65 fps. En `Split`, la lectura a memoria ocupa el 10,3 % del 3D de la Intel a nombre de la app.
- Menos CPU y memoria en `HighAll` no compensan perder un 6,7 % de fps.

**No se persigue una lectura sin 3D.** En ADR-044, capturar y convertir sin codificar quedó 5,4 fps por encima de grabar. Eso sugiere un techo del orden de 5 fps para un `Split` con transferencia gratis; es una estimación entre tandas distintas. Haría falta interoperar con Direct3D 12 y, además, otra forma de activar el codificador: hoy toda la app tendría que correr en la GPU de alto rendimiento, con el coste de batería que ADR-031 evitó.

## Carga en la NVIDIA: incompleta

- Sin límite, la NVIDIA pasó de 55 a 79 °C en menos de un minuto (≈90 W) y la vigilancia detuvo la tanda al quedar a 8 °C de su límite.
- Limitada a 90 fps (`gpus-dgpu.toml`, ≈60 W), llegó igual a 79 °C y la vigilancia la detuvo tras 7 de 24 pruebas. El margen no se redujo.
- Esas 7 pruebas dieron 90 fps en todas y un p99 de 11,5 a 12,4 ms, sin patrón. Son demasiado pocas para concluir.
- La comprobación corta previa (1 repetición de 10 s, sin límite) dio D igual que sin grabar (124,75 contra 124,76 fps), `Split` −1,7 y `HighAll` −12,7. **Es un indicio, no un resultado.**

Repetirla necesita refrigerar mejor el equipo o esperar entre pruebas a que la GPU se enfríe, y una carga que quepa en ese margen.

## Un cuadro fuera de orden

Uno de los 10 clips de la tanda incompleta (`Split`, repetición 1, el guardado al final) mostró cuatro veces el cuadro 2619, luego el 2626 y después el 2625. **La causa no está establecida.** Los otros 9 y los 36 de la carga en la Intel salieron en orden.

Hipótesis por comprobar: con la ruta sin copia de [ADR-038](038-no-copy-of-captured-frames.md), el cuadro vuelve a Windows cuando llegan dos más nuevos, aunque su conversión pueda seguir en cola; tras un parón, una conversión tardía leería una imagen posterior. La cola de lectura de `Split` entrega en el orden en que recibe. Si la hipótesis es cierta, también afectaría a la app, así que entra en la investigación de parones.

## Decisión

Se mantiene la ruta de la app: capturar, convertir y codificar en la GPU de captura. La compilación de alto rendimiento y las condiciones `HighAll` y `Split` quedan como herramientas de medida, para repetirlo en otros equipos.

## Límites

Una laptop, una carga sintética, H.264 a 1080p, tiempos entre `Present`. Solo los MFT de Media Foundation: no se probó el SDK de NVENC ni la codificación de video de Direct3D 12. No hay datos de AMD.
