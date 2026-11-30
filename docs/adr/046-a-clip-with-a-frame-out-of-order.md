# ADR-046: un clip con un cuadro fuera de orden

- **Fecha:** 2026-11-29
- **Estado:** Investigado en una laptop. **No se reprodujo y la causa no está establecida.** La hipótesis principal no se observó. La app no cambia.
- **Relación:** sale de [ADR-045](045-recording-on-another-gpu.md); comprueba algo de lo que depende [ADR-038](038-keep-captured-frames.md).

## Lo que pasó

Entre los 1.183 clips que había validado el banco, uno tenía un cuadro fuera de orden; ninguno de los 618 grabados por la app actual (D). Fue en la condición de prueba `Split`, con la carga en la NVIDIA a 90 fps. El clip mostró cuatro veces el cuadro 2619 de la carga, luego el 2626, luego el 2625 y siguió en 2628.

Por la posición dentro del clip, coincide (con la precisión de 1 s de las métricas) con el único parón de esa prueba: la etapa de codificar tardó hasta 59,3 ms y 36,5 ms en dos segundos seguidos, cuando lo normal eran 3–10 ms. La carga siguió presentando cada 11,1 ms. En `Split` esa etapa incluye convertir, leer a memoria y codificar en la NVIDIA, así que no se sabe cuál de las tres se detuvo.

## El orden del motor

Leyendo el código no se encontró un camino que invierta dos imágenes: cada entrega entra en orden en las dos ranuras de la captura; al rellenar huecos se codifica la anterior antes que la nueva; la cola de lectura de `Split` es de primero en entrar, primero en salir; los paquetes salen en el orden en que entran y las marcas de tiempo del clip crecen.

## Hipótesis 1: el cuadro se devolvía antes de que la GPU lo leyera

Con la ruta sin copia, el cuadro vuelve a Windows aunque su conversión pueda seguir pendiente. Si Windows lo reescribiera antes, la conversión vería una imagen posterior.

`otomachi-bench hazard` lo provoca: pone una barrera (`ID3D11Fence`) en la cola de la GPU, pide la lectura de un cuadro detrás de ella, devuelve el cuadro, deja seguir la captura 150 ms, abre la barrera y compara el número de imagen leído con el que tenía al entregarse. La lectura es una copia o la conversión a NV12 de la propia app. Hay un control que retiene el cuadro.

| Lecturas con el cuadro devuelto antes | Vieron otra imagen |
|---|---|
| 275 (copia y conversión; 6, 3 y 2 búferes; ventana en la Intel y en la NVIDIA; 60 de ellas sin forzar el envío del trabajo) | **0** |

- Mientras la lectura estaba pendiente, Windows entregaba un cuadro menos que los búferes del grupo y se detenía. En las tandas que lo registraron, el búfer pendiente nunca se volvió a entregar antes de tiempo ni llegó una entrega con marca de tiempo anterior a otra.
- La captura de la prueba corre en la Intel. Las 60 lecturas «sin enviar» no llaman a `Flush`, pero la propia barrera o el controlador pueden haber enviado el trabajo: indican que no se observó, no que sea imposible.

**No se observó la reutilización** en este equipo y controlador. No es una garantía para otros: la comprobación puede repetirse allí.

## Hipótesis 2: Windows entregaba las imágenes desordenadas

`otomachi-bench probe --stall-ms` deja de recoger entregas cada 2 s, como un consumidor parado, y lee el número de imagen de cada una.

| Ventana | Parones | Entregas | Fuera de orden |
|---|---|---|---|
| 720p90 ligera, NVIDIA y luego Intel | 60 y 150 ms | 35.065 | 0 |
| 1080p90 cargada, NVIDIA (hasta 75 °C) | 60 ms | 8.098 | 0 |

La sonda no es el motor: usa 4 búferes, recoge con `FrameArrived` y captura en la GPU predeterminada.

## Lo que queda

No están descartados algo propio de `Split` (la lectura a memoria o NVENC desde memoria) ni una combinación que solo se dé al grabar bajo esa carga. No se repitió la condición original: necesita la carga en la NVIDIA, que la vigilancia térmica ha detenido dos veces. `Split` no es una ruta de la app.

## Qué cambia

- **La app, nada.** No hay evidencia de que el fallo le afecte; tampoco una prueba de que no pueda afectarle.
- **El banco conserva los clips que no pasan la validación.** Este se borró tras validarlo y con él la ocasión de mirar la imagen. Si vuelve a pasar, quedan el clip, `frames.csv`, las métricas y los registros.
- `hazard` y `probe --stall-ms` quedan para repetir estas comprobaciones en otros equipos.
