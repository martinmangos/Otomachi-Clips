# ADR-044: coste de grabar, etapa por etapa

- **Fecha:** 2026-11-29
- **Estado:** Medido en una laptop (Intel UHD, la GPU de la carga y de la app).
- **Relación:** explica el coste que quedó en [ADR-038](038-no-copy-of-captured-frames.md) y [ADR-043](043-presentmon-and-saturated-cost.md).

## Método

`benchmarks/scenarios/ablation.toml`: la carga sin límite a 1080p en la Intel, 8 parejas, 30 s medidos, orden barajado. Además de sin grabar (A) y grabando (D), el motor se corta después de cada etapa. Los cortes solo existen mientras el banco mide (`OTOMACHI_METRICS` y `OTOMACHI_BENCH_CUT`) y la app normal no los usa.

| Condición | Motor |
|---|---|
| `Acquire` | recibe y elige cuadros con la misma lógica y ritmo de entregas que al grabar, y los devuelve al momento |
| `Retain` | además los retiene (sin copia, como en D) |
| `Convert` | además convierte cada turno a NV12 con el procesador de vídeo y lo envía a la GPU, sin codificar |
| `Prepared` | tras 60 cuadros pide una entrega por segundo y codifica dos imágenes convertidas una sola vez |
| `Still` | igual, pero convierte y codifica en cada turno los dos últimos cuadros |

56 pruebas sin errores y 16 clips de D validados. GPU NVIDIA: máximo 58 °C. Sin PresentMon en esta tanda: el aviso de elevación se canceló. Los contadores de GPU de Windows dan el uso de `dwm.exe` por separado.

## Resultado

fps de la carga, diferencias pareadas (IC 95 %):

| Paso | fps | Qué mide |
|---|---|---|
| `Acquire` − A | **−9,7** [−12,8, −7,8] | capturar: recibir cuadros de Windows |
| `Retain` − `Acquire` | +0,9 [−0,8, +4,0] (ruido) | retenerlos sin copiarlos |
| `Convert` − `Retain` | **−2,6** [−3,1, −2,2] | convertir a NV12 |
| D − `Convert` | **−5,4** [−6,0, −4,7] | codificar (con miniatura, entrega de paquetes y búfer) |
| **D − A** | **−16,8** [−17,4, −16,2] (−11,0 %) | todo |

La cadena anterior suma el total por construcción. Estas otras medidas, que no pasan por ella, comprueban cada parte:

| Medida | fps | Compara con |
|---|---|---|
| `Prepared` − A | −6,1 [−6,4, −5,9] | codificar solo (5,4 con captura) |
| `Still` − `Prepared` | −2,4 [−2,7, −2,1] | convertir sin capturar (2,6) |
| D − `Still` | −8,2 [−8,8, −7,7] | capturar mientras se codifica (9,7 sola) |

Coinciden en 1,5 fps o menos: en esta carga las etapas **suman aproximadamente**. Reparto del coste: **capturar ≈ 50–58 %, codificar ≈ 32–36 %, convertir ≈ 15 %**.

## Causa de la parte de captura

| | A | `Acquire` | `Retain` | `Convert` | `Prepared` | `Still` | D |
|---|---|---|---|---|---|---|---|
| Entregas de Windows por segundo | — | 98,9 | 98,7 | 96,9 | 0,9 | 0,9 | 94,6 |
| Cuadros usados por segundo | — | 62,1 | 61,9 | 61,7 | 0,9 | 0,9 | 62,2 |
| `dwm.exe` en el 3D de la Intel (ms/s) | 0,2 | 41,4 | 38,1 | 38,2 | 1,8 | 1,6 | 36,1 |
| Carga en el 3D (ms/s) | 993 | 944 | 949 | 950 | 992 | 992 | 951 |

- **El motor 3D que pierde el juego es de Windows, no de la app.** `dwm.exe` usa unos 0,4 ms de la GPU 3D por cada entrega, solo cuando la app pide cuadros. La app no usa el motor 3D en ninguna etapa.
- **Un 35–37 % de las entregas se descarta.** Windows entrega unos 95–99 cuadros por segundo para usar 62. Si el coste crece con las entregas, pedir menos lo reduciría. Queda por probar.
- `dwm.exe` explica unos 41 de los 49 ms/s que la carga pierde al capturar. El resto no está atribuido (posible: cambios de contexto en la GPU).

## Codificación y conversión

`Prepared` no usa el motor 3D y la carga sigue ocupándolo casi igual (992 ms/s), pero rinde 6,1 fps menos: **dibuja más lento mientras la Intel codifica**. El cronómetro de GPU de la carga lo ve en los cuadros lentos (p99 de 6,46 ms sin grabar a 7,12 en `Prepared` y 7,78 grabando; la mediana no cambia), y PresentMon midió en ADR-043 +0,48 ms de media de trabajo propio. Encaja con memoria y energía compartidas; no se ha medido la frecuencia de la GPU. Esto corrige a [ADR-037](037-game-like-loads.md), que descartó el codificador porque, a 720p, el coste apenas bajaba. Conversión (6 % del motor *VideoProcessing*) y codificación (13–14 % del motor de vídeo) no esperan en el 3D.

## Descartado

- **La retención de cuadros** (ADR-038) no cuesta nada medible.
- **La prioridad de la GPU**, el copiado intermedio y la miniatura no explican el coste: las dos primeras ya estaban medidas (ADR-037/038), y la miniatura (0,1 ms de media cada 2 s) entra en el paso de codificación.

## Límites

Una laptop, una carga sintética, a 1080p y con la carga y la grabación en la misma GPU. Los porcentajes no se pueden trasladar a un juego real ni a otra GPU.
