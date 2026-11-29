# ADR-039: comparación con OBS y otras grabadoras

- **Fecha:** 2026-11-28
- **Estado:** Herramienta lista; primera comparación en una laptop.
- **Relación:** usa el banco de [ADR-035](035-benchmark-harness-and-frame-pacing.md) y [ADR-037](037-game-like-loads.md).

## Decisión

La condición **E** del banco mide otra grabadora con la misma carga, ventana, contadores de GPU, proceso medido y validador de clips que la app. Se pasa con `--external "<orden>"`, que debe aceptar `start --folder --window --fps --seconds --kbps`, `save --folder` y `stop --folder`, e imprimir `{"pid"}` y `{"path"}`.

`tools/compare/obs_driver.py` maneja OBS Studio desde una **copia portátil aislada** en `target/tools/obs-bench`, con `portable_mode.txt` (la configuración queda dentro de la copia). No se toca el OBS del usuario ni su configuración. Un script Lua interno (`obs_bench.lua`) obedece archivos señal para guardar y parar: no abre puertos de red ni simula teclas.

Configuración igualada: captura de ventana con Windows Graphics Capture (la misma API que la app) y cursor, 1920×1080 a 60 fps, H.264 perfil Main sin fotogramas B, clave cada 1 s, CBR 16 000 kbps, replay de 15 s, sin dispositivos de audio (OBS añade igualmente una pista en silencio), vista previa apagada y minimizado en la bandeja. OBS y la app, sin permisos de administrador.

Lo que no tiene equivalente directo es el esfuerzo del codificador, así que cada codificador de OBS se midió en dos ajustes, comprobados en el log de OBS (`--preset` y `--set clave=valor` los fijan):

| NVENC | *preset* | *tune* | doble pasada | *lookahead* | AQ |
|---|---|---|---|---|---|
| Por defecto de OBS | p5 | hq | un cuarto de resolución | 8 cuadros | sí |
| Ligero | p1 | ull | no | no | no |

| QSV | `target_usage` | `latency` |
|---|---|---|
| Por defecto de OBS | TU4 | `normal` (el log indica *lookahead* de 60) |
| Ligero | TU7 | `low` |

### Dos errores propios, corregidos

- El segundo clip se guardaba **después** de cerrar la carga, y OBS (que sigue grabando) terminaba en negro (cuadros ilegibles). Ahora la carga se «congela» (cierra la medición y sigue dibujando) y se guarda antes de cerrarla. En las dos tandas anteriores al arreglo, los 20 clips de la app no tenían ningún cuadro ilegible.
- El controlador imponía a QSV `latency=ultra-low` para esquivar un fallo de arranque. Con la GPU saturada y todo en la Intel, una prueba con ese ajuste dejó sin codificar el 73 % de los cuadros; con `normal` o `low`, el 0,1 %. Por eso también había dado por no válida la variante NVIDIA + QSV. Ahora, sin `--set`, OBS usa su latencia por defecto.

## Qué se pudo comparar

OBS **32.1.0** (el instalado en el equipo; la 33.0.3 no se probó). En esta laptop híbrida:

| Configuración de OBS | Resultado |
|---|---|
| **Todo en la Intel** con QSV (la GPU que usa la app) | Comparada, con dos ajustes. Hubo que asignar la GPU de ahorro de energía al `obs64.exe` de la copia en la configuración gráfica de Windows (con permiso del usuario; quitada al terminar). Sin esa asignación la Intel es el adaptador 1 de OBS y QSV no arrancó (`MFX_ERR_NOT_FOUND`) |
| En la NVIDIA con NVENC (lo que OBS hace si no se asigna nada) | Comparada, con dos ajustes |
| En la NVIDIA codificando con QSV de la Intel | Solo una prueba corta, sin parejas: OBS usa su codificador QSV antiguo y no dejó cuadros sin codificar |
| Captura de juego (inyectada en la carga de prueba) | Sin comparar: se engancha, pero solo se probó antes de la asignación, cuando QSV fallaba |

## Resultados

La carga corre en la Intel. 5 parejas por escenario y ajuste; cada tanda midió otra vez «sin grabar» y la app (`2e72d37`). Intervalos: IC 95 % de OBS − app. En las cuatro configuraciones, 80 grabaciones (40 de la app y 40 de OBS, con 2 clips cada una), sin errores y sin cuadros ilegibles ni desordenados.

### Todo en la Intel

**Sin límite de fps (GPU al máximo)**

| | QSV por defecto: sin grabar / app / OBS | OBS − app | QSV ligero: sin grabar / app / OBS | OBS − app |
|---|---|---|---|---|
| fps de la carga | 152,0 / 131,5 / 99,7 | −31,8 [−37,4, −27,5] | 153,8 / 136,6 / 115,2 | −21,5 [−22,4, −20,5] |
| fps perdidos | — / **13,5 %** / 34,4 % | | — / **11,2 %** / 25,1 % | |
| 1 % low (fps) | 108,9 / 77,2 / 48,6 | −28,6 [−48,0, −10,0] | 123,0 / 107,2 / 82,8 | −24,5 [−27,5, −20,5] |
| p99 del cuadro (ms) | 8,1 / 11,5 / 18,8 | +7,3 [+3,4, +11,2] | 7,5 / 8,9 / 11,6 | +2,8 [+2,5, +3,0] |
| Repetidos en los clips | — / 0,01 % / 9,38 % | | — / 0,00 % / 7,29 % | |

**Carga fija a 60 fps** (ambas mantienen 60 fps)

| | QSV por defecto: app / OBS | QSV ligero: app / OBS |
|---|---|---|
| 1 % low (fps) | 52,3 / 54,7 (OBS +2,3 [+1,5, +3,6]) | 52,7 / 54,8 (OBS +2,1 [−1,2, +4,8]) |
| Repetidos en los clips | **0,00 %** / 6,00 % (0,0–12,6 por clip) | **0,00 %** / 11,68 % (7,2–16,1 por clip) |

**Recursos**

| | QSV por defecto | QSV ligero |
|---|---|---|
| CPU, % de un núcleo (app / OBS) | 13,1–16,8 / 18,0–23,2; OBS +4,9 a +6,3 | 11,0–13,3 / 14,9–16,7; OBS +3,4 a +3,8 |
| Memoria | OBS usa 18–19 MB más | OBS usa 13–15 MB más |
| Motor 3D de la Intel usado por la grabadora | app < 0,5 %; OBS 26–28 % | app < 0,5 %; OBS 19–20 % |
| Motor de vídeo de la Intel, codificación (app / OBS) | ≈14 % / ≈9 % | ≈13–14 % / ≈9 % |
| Tamaño de los clips (app / OBS) | 30,5–30,6 / 28,2–28,7 MB | 30,0–32,2 / 28,1–28,2 MB |

La app convierte el color en el procesador de vídeo (≈6–7 %).

### OBS en la NVIDIA

**Sin límite de fps**

| | NVENC por defecto: sin grabar / app / OBS | OBS − app | NVENC ligero: sin grabar / app / OBS | OBS − app |
|---|---|---|---|---|
| fps de la carga | 150,1 / 133,3 / 127,6 | −5,7 [−9,4, −3,7] | 153,8 / 136,6 / 136,2 | −0,4 [−2,4, +1,8] |
| fps perdidos | — / 11,2 % / 15,0 % | | — / 11,2 % / 11,5 % | |
| 1 % low (fps) | 116,1 / 93,2 / 55,6 | −37,6 [−48,5, −26,7] | 105,2 / 86,8 / 58,5 | −28,3 [−33,9, −22,4] |
| p99 del cuadro (ms) | 8,1 / 10,2 / 17,4 | +7,2 [+6,2, +8,3] | 8,5 / 10,4 / 16,8 | +6,4 [+6,1, +6,7] |
| Repetidos en los clips | — / 0,00 % / 6,31 % | | — / 0,00 % / 8,03 % | |

**Carga fija a 60 fps**

| | NVENC por defecto: app / OBS | NVENC ligero: app / OBS |
|---|---|---|
| 1 % low (fps) | 56,8 / 57,5 (OBS +0,6 [+0,5, +0,8]) | 55,4 / 57,0 (OBS +1,6 [−0,1, +3,0]) |
| Repetidos en los clips | **0,00 %** / 6,31 % (0,8–14,8 por clip) | **0,00 %** / 7,78 % (1,3–12,4 por clip) |

**Recursos**

| | NVENC por defecto | NVENC ligero |
|---|---|---|
| CPU, % de un núcleo (app / OBS) | 12,0–13,1 / 12,3–14,2; sin diferencia clara | 14,2–14,8 / 15,6–16,1; OBS +1,3 a +1,4 |
| Memoria | OBS usa 36–39 MB más | OBS usa 39–41 MB menos (≈207 frente a ≈247 MB) |
| NVIDIA VideoEncode (OBS) | ≈58–59 % | ≈19 % |
| Tamaño de los clips (app / OBS) | 29,9–30,9 / 29,1–29,2 MB | 29,9–31,1 / 28,6–28,9 MB |

### Notas sobre las medidas

- De los 80 clips de la app en las cuatro configuraciones, uno tuvo **1 cuadro repetido** de 847 (todo en la Intel, QSV por defecto, sin límite de fps); los otros 79, ninguno.
- En la carga fija, los cuadros repetidos y los perdidos de cada clip de OBS coinciden o difieren en 1: repite uno y salta el siguiente. Encaja con que OBS tome el último cuadro con su propio reloj de 60 Hz, que se desfasa respecto a la fuente; no se ha comprobado dentro de OBS. El informe de OBS no refleja estos repetidos (0,0–0,2 % de cuadros perdidos en las sesiones revisadas), como le pasaba a la app antes de ADR-035.
- El reloj de composición de Windows cambia solo (180 o 165 Hz). NVENC por defecto: 180 Hz. NVENC ligero: 180, 165 y 180 (antes, entre escenarios y después). QSV por defecto: 180, 165 y 165. QSV ligero: 165 en las tres. El banco no lo registra por prueba; las parejas se miden seguidas.
- El coste de la app varió entre tandas (11,2–13,5 %), así que las comparaciones válidas son las de cada tanda.

## Lectura

- **Compartiendo la GPU con el juego (todo en la Intel), la app cuesta bastante menos que OBS** en los dos ajustes: 11–14 % de fps frente a 25–34 %, con mejor 1 % low sin límite de fps y menos CPU y memoria. Es la comparación más parecida.
- **Si OBS puede llevarse la grabación a la segunda GPU (NVIDIA) con NVENC ligero, no hay diferencia medible en fps** (el intervalo admite unos ±2 fps de ≈136). Con NVENC por defecto, la app quita unos 4 puntos menos. La ventaja de la app no es general: depende de dónde se ejecute OBS.
- **Posible causa, sin aislar:** en la Intel, OBS usa un 19–28 % del motor 3D, el que necesita el juego, y la app casi nada.
- **Regularidad de los clips:** en las cuatro configuraciones OBS repitió de media un 6–12 % de los cuadros; la app, prácticamente ninguno.
- **Sin límite de fps, el 1 % low fue peor con OBS en las cuatro.** A 60 fps fijos no: ahí OBS quedó igual o hasta unos 2 fps por encima. **Corregido en [ADR-043](043-presentmon-and-saturated-cost.md):** ese 1 % low es entre `Present` de la carga. Medido en pantalla (solo con OBS en la NVIDIA), la ventaja de la app a 1080p es mucho menor y a 720p la tiene OBS.
- **La calidad de imagen se comparó después**, en [ADR-040](040-picture-quality.md); aquí solo se mide coste y regularidad.
- Es **una sola laptop** y una carga sintética. No dice qué pasa con juegos reales, con el juego en la NVIDIA, en otras GPU, con OBS 33, con captura de juego ni con OBS ejecutado como administrador (que puede cambiar su prioridad en la GPU).

## Siguientes pasos posibles

- Registrar el reloj de composición en cada prueba.
- La calidad, el color y las etiquetas de color de los clips: [ADR-040](040-picture-quality.md).
