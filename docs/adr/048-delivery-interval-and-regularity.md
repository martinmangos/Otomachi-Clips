# ADR-048: regularidad con juegos rápidos e intervalo de entrega de 13,9 ms

- **Fecha:** 2026-11-29
- **Estado:** Probado y descartado. La app no cambia. Medido en una laptop.
- **Relación:** responde en parte al pendiente de [ADR-047](047-late-frames.md); no cambia el intervalo adaptativo de [ADR-035](035-benchmark-harness-and-frame-pacing.md).

## Pregunta

Con un juego a más de 60 fps, el clip no avanza siempre los mismos cuadros del juego (ADR-036). ¿Se puede repartir mejor sin retener cuadros, sin demora y sin perder ninguno de un juego a 60 o menos?

## Análisis sobre capturas guardadas

48 capturas de la sonda con cuadros numerados (fuente libre y a 60, 75, 90, 120, 144, 165 y 180 fps; intervalos de 1, 8,33 y 13,89 ms; composición a 165 y a 180 Hz), repasadas con la regla actual y con otras. El techo es un cálculo que conoce de antemano todas las entregas y la imagen de cada una; la app no puede alcanzarlo.

| Regla | Desviación media del paso (ms) | En el paso ideal | Repetidos evitables |
|---|---|---|---|
| Actual | 5,19 | 77,6 % | 1,04 % |
| La entrega más cercana a su turno (retiene un cuadro más) | 4,96 | 79,5 % | 0,81 % |
| Ídem, sin oscilar entre dos | 4,85 | 80,3 % | 0,64 % |
| Aceptar desde 0,75 intervalos antes del turno | 5,12 | 79,3 % | 1,13 % |
| Exigir separación respecto a la imagen anterior | 6,01 | 75,4 % | 4,88 % |

- **Ninguna regla simple lo resuelve.** La mejor retiene un cuadro más y gana 0,34 ms; mejora 17 capturas y empeora 9.
- **Pesa más qué entrega Windows.** Para las reglas sin conocimiento previo, el intervalo pedido cambia más el resultado que la regla, y depende del reloj de composición: a 180 Hz, con una fuente de 180 fps, el paso ideal pasaba de 0,9 % (8,33 ms) a 87,3 % (13,89 ms).
- La simulación daba 13,89 ms como candidato: mejor con casi todas las fuentes rápidas a 165 Hz y con 120, 165 y 180 fps a 180 Hz, y sin pérdida visible a 60 fps (97,6 → 98,2 % a 165 Hz; 100 → 99,2 % a 180 Hz). En esas capturas, con una fuente de 60 o 75 fps y 13,89 ms, Windows entregó de 59,6 a 60,2 cuadros por segundo: **sin ningún margen**.

## Grabaciones reales

Condición `Mid` del banco: la app grabando con `MinUpdateInterval` fijo en 13.889 µs, frente a `D` (la app). La principal se puso temporalmente a 165 Hz y luego volvió a 180. 103 pruebas, 196 clips, sin errores ni cuadros fuera de orden; GPU NVIDIA a 61 °C como máximo.

**El reloj no se mantuvo a 180 Hz.** Se identificó en cada prueba por las marcas de los cuadros: tras restaurar la pantalla, Windows compuso a 180 Hz solo durante parte de la tanda de cadencias. Las pruebas de coste y la segunda de GPU saturada compusieron a 165 Hz.

### Juego a 60 fps o menos: pierde cuadros

Con una fuente de 60 fps o menos, cada cuadro del juego que falta es un repetido que se podía evitar.

| GPU Intel saturada, 6 clips por celda | Perdidos, D | Perdidos, `Mid` |
|---|---|---|
| Carga ligera, primera tanda (juego a 60 fps) | 0,02 % (1 cuadro) | **15,8 %** |
| Carga pesada, primera tanda (≈47 fps) | 0 | **3,3 %** |
| Carga ligera, segunda tanda (≈50 fps) | 0 | **2,0 %** |
| Carga pesada, segunda tanda (≈56 fps) | 0 | **6,4 %** |

Las 12 grabaciones `Mid` perdieron cuadros (de 0,4 a 23 %). En las 12 de D faltó uno en total.

Sin saturar:

| Fuente | Composición | Repetidos evitables, D | Repetidos evitables, `Mid` |
|---|---|---|---|
| 60 fps | 165 Hz | 0 % | **9,6 y 11,9 %** |
| 60 fps | 180 Hz | 0 % | 0 y 0,2 % |
| 75 fps | 165 Hz | 0 % | 0,3 y 0,4 % |
| 75 fps | 180 Hz | 0 % | **6,6 y 7,8 %** |

**Causa inmediata:** con 13,89 ms entran muchas menos entregas y, con un juego lento, a veces menos que sus cuadros. Con una fuente de 60 fps, `Mid` recibió unas 52 por segundo a 165 Hz y 58 a 180 Hz; D, unas 60 (aproximado, a partir de los registros del motor; puede quedar hasta un 6 % por debajo). En las cadencias rápidas, `Mid` se quedó en 54–71. Por qué grabando se entrega menos que en la sonda no está establecido.

### Juego a más de 60 fps: mejora según el caso

Porcentaje de avances en el paso ideal, dos pruebas (`1ª / 2ª`).

| Fuente | 165 Hz, D | 165 Hz, `Mid` | 180 Hz, D | 180 Hz, `Mid` |
|---|---|---|---|---|
| 90 fps | 86 / 89 | **99 / 99** | **100 / 99** | 92 / 96 |
| 120 fps | 43 / 33 | 51 / 51 | 76 / 81 | 100 / 69 |
| 144 fps | 76 / 77 | 71 / 75 | 76 / 69 | 52 / 76 |
| 165 fps | 84 / 62 | **90 / 90** | 53 | **92** |
| 180 fps | 30 / 37 | 36 / 37 | 9 | **99** |

- A 180 Hz, las fuentes de 165 y 180 fps tienen una sola prueba: en la otra pareja, D compuso a 165 Hz.
- Sin límite (≈330–390 fps), el paso fue más irregular con `Mid`: desviación/media de 0,35–0,36 frente a 0,24–0,33.
- No hay una mejora general: gana claramente en unos casos y pierde en otros.

### Coste para el juego

Carga sin límite que satura la Intel, 5 parejas, composición a 165 Hz. Con `Mid` hubo ≈65 entregas por segundo en lugar de ≈87. Frente a D, el tiempo por cuadro mediano bajó un 4,9 % (claro), mientras que los fps medios (+3,4 %) y el 1 % low (+12,8 %) quedan dentro del ruido. En la tanda saturada, los fps del juego subieron un 3–4 % en la segunda sesión y no mejoraron en la primera (−0,5 %, ruido; −2,9 %). Es la misma disyuntiva que en [ADR-044](044-cost-by-stage.md): menos entregas pueden aliviar al juego, pero empeoran el clip.

## Decisión

**No cambiar nada.** Un juego a 60 fps o menos no puede perder cuadros por repartir mejor los de uno más rápido.

**Usarlo solo con juegos rápidos no queda justificado:**
- La ventaja no es consistente y depende del reloj de composición, que la app no controla.
- Con las entregas limitadas a unas 55–70 por segundo, la app tendría dificultades para saber cuánto más rápido va el juego o cuándo baja de ritmo, que es justo lo que necesitaría para volver atrás (inferencia; no se probó una regla así).

`Mid` se conserva en el banco, junto a `Wide` y `Dense`, para repetirlo en otros equipos.

## Lo que falló del análisis previo

La simulación no predijo la pérdida a 60 fps y 165 Hz. Repasaba entregas capturadas por la sonda, no por la app grabando, y esas entregas ya no tenían margen sobre 60 por segundo. **Una simulación sobre capturas de la sonda sirve para descartar o proponer, no para aprobar un cambio de entrega.**

## Sin explicar

- La carga de la segunda sesión saturada, con una calibración casi igual (329 frente a 326 iteraciones), tardó más en la GPU: 18,1 ms por cuadro frente a 14,4. No se midió la frecuencia. Cada comparación D/`Mid` es dentro de su sesión.
- La regularidad con fuentes rápidas sigue pendiente: varía mucho entre pruebas también con la app actual.

## Límites

Una laptop, carga sintética y dos pruebas por cadencia a 720p. Los análisis están en `benchmarks/results/2026-11-28-regularity/scripts/` y los datos en `benchmarks/results/2026-11-29-mid/` (no se versionan).
