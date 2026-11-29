# ADR-039: comparación con OBS y otras grabadoras

- **Fecha:** 2026-11-28
- **Estado:** Herramienta lista; primera comparación en una laptop.
- **Relación:** usa el banco de [ADR-035](035-benchmark-harness-and-frame-pacing.md) y [ADR-037](037-game-like-loads.md).

## Decisión

La condición **E** del banco mide otra grabadora con la misma carga, ventana, contadores de GPU, proceso medido y validador de clips que la app. Se pasa con `--external "<orden>"`, que debe aceptar `start --folder --window --fps --seconds --kbps`, `save --folder` y `stop --folder`, e imprimir `{"pid"}` y `{"path"}`.

`tools/compare/obs_driver.py` maneja OBS Studio desde una **copia portátil aislada** en `target/tools/obs-bench`, con `portable_mode.txt` (la configuración queda dentro de la copia). No se toca el OBS del usuario ni su configuración. Un script Lua interno (`obs_bench.lua`) obedece archivos señal para guardar y parar: no abre puertos de red ni simula teclas.

Configuración igualada: captura de ventana con Windows Graphics Capture (la misma API que la app) y cursor, 1920×1080 a 60 fps, H.264 perfil Main sin fotogramas B, clave cada 1 s, CBR 16 000 kbps, replay de 15 s, sin dispositivos de audio (OBS añade igualmente una pista en silencio), vista previa apagada y minimizado en la bandeja. Lo que no tiene equivalente directo es el esfuerzo del codificador, así que NVENC se midió en dos ajustes, comprobados en el log de OBS (`--set clave=valor` fija cualquiera):

| NVENC | *preset* | *tune* | doble pasada | *lookahead* | AQ |
|---|---|---|---|---|---|
| Por defecto de OBS | p5 | hq | un cuarto de resolución | 8 cuadros | sí |
| Ligero | p1 | ull | no | no | no |

Al validar el banco apareció un defecto propio: el segundo clip se guardaba **después** de cerrar la carga, y OBS (que sigue grabando) terminaba en negro (cuadros ilegibles). Ahora la carga se «congela» (cierra la medición y sigue dibujando) y se guarda antes de cerrarla. En las dos tandas anteriores al arreglo, los 20 clips de la app no tenían ningún cuadro ilegible.

## Qué se pudo comparar

OBS **32.1.0** (el instalado en el equipo; la 33.0.3 no se probó). En esta laptop híbrida:

| Configuración de OBS | Resultado |
|---|---|
| Se ejecuta en la NVIDIA (su elección por defecto) y codifica con NVENC | Comparada, con dos ajustes de NVENC (abajo) |
| En la NVIDIA codificando con QSV de la Intel | No válida: el propio OBS informa ≈85 % de cuadros sin codificar |
| Todo en la Intel con QSV (lo más parecido a la app) | No arranca: `MFX_ERR_NOT_FOUND` cuando la Intel es el adaptador 1 de OBS, también sin *lookahead*. Asignar la Intel a esa copia en la configuración gráfica de Windows podría arreglarlo; es un ajuste del sistema y no se cambió |
| Captura de juego (inyectada en la carga de prueba) | Se engancha, pero se probó solo en la Intel, con el mismo fallo de QSV |

## Resultados

La carga corre en la Intel y OBS en la NVIDIA. 5 parejas por escenario y ajuste; cada tanda midió otra vez «sin grabar» y la app (`2e72d37`). Intervalos: IC 95 % de OBS − app. Las 40 grabaciones, sin errores y sin cuadros ilegibles ni desordenados.

**Sin límite de fps (GPU de la carga al máximo)**

| | NVENC por defecto: sin grabar / app / OBS | OBS − app | NVENC ligero: sin grabar / app / OBS | OBS − app |
|---|---|---|---|---|
| fps de la carga | 150,1 / 133,3 / 127,6 | −5,7 [−9,4, −3,7] | 153,8 / 136,6 / 136,2 | −0,4 [−2,4, +1,8] |
| fps perdidos | — / 11,2 % / 15,0 % | | — / 11,2 % / 11,5 % | |
| 1 % low (fps) | 116,1 / 93,2 / 55,6 | −37,6 [−48,5, −26,7] | 105,2 / 86,8 / 58,5 | −28,3 [−33,9, −22,4] |
| p99 del cuadro (ms) | 8,1 / 10,2 / 17,4 | +7,2 [+6,2, +8,3] | 8,5 / 10,4 / 16,8 | +6,4 [+6,1, +6,7] |
| Repetidos en los clips | — / **0,00 %** / 6,31 % | | — / **0,00 %** / 8,03 % | |

**Carga fija a 60 fps**

| | NVENC por defecto: app / OBS | NVENC ligero: app / OBS |
|---|---|---|
| fps de la carga | 60,0 / 60,0 | 60,0 / 60,0 |
| 1 % low (fps) | 56,8 / 57,5 (OBS +0,6 [+0,5, +0,8]) | 55,4 / 57,0 (OBS +1,6 [−0,1, +3,0]) |
| Repetidos en los clips | **0,00 %** / 6,31 % (0,8–14,8 por clip) | **0,00 %** / 7,78 % (1,3–12,4 por clip) |

**Recursos**

| | NVENC por defecto | NVENC ligero |
|---|---|---|
| CPU, % de un núcleo (app / OBS) | 12,0–13,1 / 12,3–14,2; sin diferencia clara | 14,2–14,8 / 15,6–16,1; OBS +1,3 a +1,4 |
| Memoria | OBS usa 36–39 MB más | OBS usa 39–41 MB menos (≈207 frente a ≈247 MB) |
| NVIDIA VideoEncode (OBS) | ≈58–59 % | ≈19 % |
| Tamaño de los clips (app / OBS) | 29,9–30,9 / 29,1–29,2 MB | 29,9–31,1 / 28,6–28,9 MB |

La app codifica en la Intel (VideoDecode ≈14 % y conversión de color ≈6–7 %).

En la carga fija, los cuadros repetidos y los perdidos de cada clip de OBS coinciden o difieren en 1: repite uno y salta el siguiente. Encaja con que OBS tome el último cuadro con su propio reloj de 60 Hz, que se desfasa respecto a la fuente; no se ha comprobado dentro de OBS. Su propio informe, en las sesiones por defecto, dio 0,1 % de cuadros perdidos: no refleja estos repetidos, como le pasaba a la app antes de ADR-035.

El reloj de composición de Windows midió 180 Hz durante la tanda por defecto. En la ligera midió 180 Hz antes y después y 165 Hz entre los dos escenarios; el banco no lo registra por prueba. Las parejas se miden seguidas y la app no repitió cuadros en ningún clip.

## Lectura

- **Coste en fps:** frente al NVENC ligero de OBS **no hay diferencia medible** (el intervalo admite unos ±2 fps de ≈136). Frente a OBS por defecto, la app quita al juego unos 4 puntos menos; esa ventaja desaparece al aligerar NVENC, así que no es una ventaja general de la app.
- **Regularidad de los clips:** en esta laptop la app no repitió ningún cuadro y OBS repitió de media un 6–8 %, con los dos ajustes.
- **Regularidad del juego sin límite de fps:** con OBS el 1 % low fue peor con los dos ajustes (56–59 frente a 87–93 fps). Puede deberse a la copia entre GPUs que hace OBS al ejecutarse en la NVIDIA; no se ha aislado. A 60 fps fijos no aparece.
- **No se comparó la calidad de imagen** (haría falta una referencia sin pérdidas alineada): no se sabe qué clips se ven mejor a 16 Mbps, y un *preset* más ligero suele ceder calidad.
- Tampoco dice qué pasa con todo en la Intel, con OBS 33, con captura de juego, con juegos reales, en otras GPU o con el juego en la NVIDIA.

## Siguientes pasos posibles

- Con permiso del usuario, asignar la Intel a la copia de OBS en la configuración gráfica de Windows para comparar con todo en la Intel.
- Comparar calidad de imagen contra una referencia sin pérdidas y registrar el reloj de composición en cada prueba.
- Observado de paso: los clips de la app no declaran espacio de color (`color_space` desconocido en FFprobe).
