# ADR-036: los cambios pequeños no ocupan turnos

- **Fecha:** 2026-11-28
- **Estado:** Implementado. Probado en una laptop.
- **Relación:** resuelve el caso del cursor que [ADR-035](035-benchmark-harness-and-frame-pacing.md) dejó sin confirmar.

## Contexto

La versión de ADR-035 repetía entre 0 % y 50 % de los cuadros del clip según la tanda, sobre todo al grabar la pantalla (la fuente por defecto). La traza del regulador no mostraba descartes.

## Causa (medida sin la app)

`otomachi-bench probe` es un consumidor de Windows Graphics Capture independiente del motor: lee el número de cuadro de la carga en cada entrega. Con la carga a 60 fps y la pantalla a 180 Hz, en 25 s por caso:

| Caso | Entregas/s, ventana | Con la misma imagen | Entregas/s, pantalla | Con la misma imagen |
|---|---|---|---|---|
| Cursor fuera de la carga | 60 | 0 % | 91 | 34 % |
| Cursor quieto sobre la carga | 74 | 19 % | 106 | 43 % |
| Cursor en círculos | 161 | 63 % | 190 | 68 % |
| Cursor barriendo | 190 | 68 % | 194 | 69 % |
| En círculos, sin capturar el cursor | 60 | 0 % | 190 | 68 % |

- Mover el cursor genera entregas con la misma imagen. Al grabar la pantalla ocurre **aunque no se capture el cursor**, y también cuando cambia otra cosa del escritorio (animaciones de otras ventanas).
- La captura no distinguía esas entregas: la primera que llegaba para un turno lo ocupaba, y el cuadro nuevo siguiente quedaba "adelantado" y se descartaba dentro de la captura, donde la traza no lo veía. Que ocurriera mucho o nada dependía de la fase entre la fuente y el cursor, que se desplaza (el limitador de la carga y la pantalla usan relojes distintos).
- `Direct3D11CaptureFrame.DirtyRegions` (Windows 11 24H2+) separa los casos por completo en estas medidas, a 2560×1440:

| Entrega | Área cambiada |
|---|---|
| Cuadro nuevo de la carga | Toda su ventana (al menos 921 600 px, el 25 % de la pantalla) |
| Solo el cursor | 700–1 200 px |
| Otras ventanas con la misma imagen de la carga | Hasta 95 500 px (2,6 %) |

## Decisión

- Una entrega que cambia **menos de 1/20 de la imagen** no compite por turnos. La captura guarda solo la más reciente, **sin copiarla**.
- Un turno sin imagen nueva toma ese cambio pendiente (así el cursor sigue moviéndose en el clip) y solo entonces se copia. Si no hay ninguno, repite, como antes.
- Para decidir `MinUpdateInterval` (ADR-035), los cambios pequeños cuentan como sobrantes. Con el cursor en movimiento la captura pide menos entregas.
- Donde Windows no informa de las zonas cambiadas (anterior a 24H2), todo cuenta como imagen nueva, como antes.

### Descartado

- **Quitar el cursor de la captura:** no evita las entregas al grabar la pantalla, y quita el cursor de los clips.
- **No contar los cambios pequeños para `MinUpdateInterval`:** con el cursor en movimiento se pedían todas las composiciones y el uso 3D total de la Intel subía de ≈39,5 % a ≈50,3 % (con ≈42,6 % al contarlos). En ambos casos no hubo repetidos.

## Resultados

Anterior = commit `c9871a0`. Cada grabación guarda dos clips de 15 s (unos 860 cuadros). Cursor en círculos sobre la imagen durante toda la prueba, 3 parejas por escenario, orden barajado.

| Escenario | Anterior: repetidos por clip | Nueva: repetidos por clip |
|---|---|---|
| Pantalla 2560×1440 (diseño final) | 2/0 · 9/33 · **429/432** | 0/0 · 3/6 · 0/2 |
| Ventana 720p (diseño intermedio, sin contar los cambios pequeños para el intervalo) | 0/0 · 0/0 · **407/407** | 0/0 · 0/0 · 0/0 |

Coste en la pantalla completa con cursor: uso 3D total de la Intel unos 2,5 puntos más (41,0–45,7 % frente a 38,9–43,9 %). La carga se mantuvo en 60 fps; su 1 % low no mostró diferencias fuera del ruido entre parejas.

Reproducir (mueve el cursor real; no usar el equipo mientras corre):

```powershell
target\release\otomachi-bench.exe cursor circle 1280 720 300 340
```

mientras en otra terminal corre `otomachi-bench run benchmarks\scenarios\cursor-screen.toml` (o `cursor-window.toml` con el centro 640 400 y radio 200).

### Comprobación de regresiones

`quick` con 3 parejas, frente a `c9871a0`, cursor fuera de la carga. Los 12 clips grabados de cada carga decodificaron sin errores.

| Carga | Efecto sobre la carga, nueva frente a anterior | Repetidos |
|---|---|---|
| GPU saturada, 60 fps | 60 fps en ambas. 1 % low y 0,1 % low sin diferencia clara (los intervalos admiten hasta −8 % y −34 %). | 0 a 2 cuadros por clip en ambas |
| Sin límite | **−0,9 % de fps y −1,4 % de 1 % low** (diferencias claras); p99 +0,1 ms. CPU del motor +1,5 puntos de un núcleo. Dentro del objetivo del 1–2 %, pero es un coste. | 0 en ambas |

No se ha separado de dónde sale ese coste (lectura de las zonas cambiadas en cada entrega o trabajo de Windows al calcularlas).

### Cadencias de la fuente

Carga a 720p grabada a 60 fps, una prueba por cadencia con la versión nueva. Los repetidos «obligados» son (60 − N)/60 con una fuente de N < 60 fps.

| Fuente | 30 | 50 | 59 | 60 | 61 | 75–180 y sin límite (≈448) |
|---|---|---|---|---|---|---|
| Repetidos en el clip | 49,89 % | 16,69 % | 1,72 % | 0 % | 0,14 % | 0 % |
| Obligados | 50 % | 16,67 % | 1,66 % | 0 % | 0 % | 0 % |

Por encima de 60 fps, los cuadros de origen que faltan coinciden con los esperados ((N − 60)/60).

**Regularidad con fuentes rápidas** (2 parejas por cadencia). Cuadros de origen que avanza la imagen entre dos cuadros del clip:

| Fuente → ideal | Anterior: media, desviación, proporción en el ideal | Nueva |
|---|---|---|
| 120 → 2 | 2,00 · 0,75 · 52 % | 2,00 · 0,59 · 65 % |
| 144 → 2,4 (2 o 3) | 2,40 · 0,92 · 70 % | 2,40 · 0,88 · 73 % |
| 180 → 3 | 3,00 · 1,07 · 6 % | 3,00 · 0,92 · 38 % |

La nueva no repite nada y es algo más regular, pero queda lejos del ideal. La hipótesis siguiente se probó:

### Elegir el cuadro más cercano a la hora de cada turno: descartado

Se simularon reglas sobre capturas reales de la sonda (fuentes de 60 a 180 fps y sin límite, con las entregas tal como las recibe el motor, en los dos relojes de composición de abajo). La irregularidad se mide con la hora de `Present` de cada cuadro: cuánto se aparta de 16,67 ms lo que avanza la imagen entre dos cuadros del clip.

| Promedio de 16 casos | Irregularidad (RMS) | Repetidos evitables |
|---|---|---|
| Regla actual, repetir tras 8,3 ms sin cuadro | 5,42 ms | 1,12 % |
| Regla actual, repetir tras 16,7 ms | 5,33 ms | 0,74 % |
| Más cercano al turno, ajustando la hora a la fuente | 4,80–4,95 ms | 0,68–0,78 % |

Elegir el más cercano mejora la irregularidad alrededor de un 10 %, pero empeora en algunos casos (165 fps a 180 Hz, 144 fps a 165 Hz) y obliga a retener cuadros sin copiar y decidir con uno de antelación. El límite con fuentes rápidas es cada cuánto entrega Windows (espaciado para no costar fps). **No se implementa.** La simulación no es fiel caso por caso: predijo una mejora a 75 fps que en la app no existe.

### Repetir tras un intervalo completo: aplicado

Un turno sin imagen nueva se repite pasado **un intervalo** de su hora (16,7 ms a 60 fps), no medio; el mínimo de 1,5 refrescos no cambia. Los cuadros que llegan tarde ocupan su turno; en un replay la demora no importa. En la app, frente a `efb80a2`:

| Caso | Parejas | Repetidos evitables, antes → después | Irregularidad, diferencia (IC 95 %) |
|---|---|---|---|
| 60 fps | 3 | 0,43–0,73 % → 0 % (IC 95 % de −0,74 a −0,43 puntos) | −1,46 ms [−2,02, −0,77] |
| 75 fps | 6 | 0 % → 0 % (una prueba 0,28 %) | sin diferencia clara |
| 90 fps | 8 | 0 % → 0 % | +0,00 ms [−0,09, +0,12] |
| GPU saturada, 60 fps | 5 | media 0,40 % → 0,00 % (sin diferencia clara) | fps y 1 % low sin diferencia clara |

En las 25 parejas juntas, el uso 3D total cambió +0,10 puntos [−1,08, +1,24] y el del motor +0,11 [−0,02, +0,24].

Una primera tanda de 90 fps con 3 parejas dio +0,87 ms con un intervalo que excluía el cero; con 8 no apareció. Con 3 parejas, "claro" no basta en estas pruebas. No se repitió el caso del cursor con este cambio.

### El reloj con que Windows compone la captura cambia solo

Con el monitor grabado a 180 Hz y la pantalla integrada a 165 Hz, las marcas de la captura salieron unas veces en múltiplos de 5,56 ms (180 Hz) y otras de 6,06 ms (165 Hz), sin cambiar nada en la configuración; `DXGI_FRAME_STATISTICS` seguía dando 180 Hz para la ventana. La causa no se conoce. Explica parte de las diferencias entre tandas: la regla anterior, con una fuente de 60 fps, repetía en la simulación a 165 Hz (1,2 %) y no a 180 Hz. Al comparar versiones conviene anotar el paso de composición (`probe` con `--min-interval-us 1000`: mediana de `stamp_gap_ms`).

## Cortes de captura de 100–170 ms (ADR-035): no reproducidos

4 min con la sonda sin la app y 4 min grabando con la app: ningún hueco de más de 50 ms salvo el de arranque; en la sonda, entrega más lenta 20,8 ms tras su marca. Antes, 60 s de traza tampoco los mostraron. **La causa sigue sin identificarse.** Si vuelven, la sonda y `frames.csv` (hora de cada `Present`) dicen si faltan en lo que entrega Windows o en el motor.

## Observabilidad

- **PresentMon y WPR: no disponibles.** Necesitan administrador y en esta sesión se canceló el aviso de elevación. `tools/profiling` los ejecuta con elevación limitada a ellos; ese script **aún no se ha ejecutado**.
- **Alternativa sin administrador:** la carga registra por cuadro (`frames.csv`) la hora QPC de cada `Present` y `DXGI_FRAME_STATISTICS`. Da la cadencia en pantalla (refrescos entre cuadros mostrados; refresco medido 5,5556 ms = 180,0 Hz). Las demoras hasta la pantalla salen negativas en parte de los casos: **no se usan como latencia**.
- Esa cadencia muestra que la propia carga a 60 fps no sale cada 3 refrescos exactos: entre 0 % y 40 % de sus cuadros salen a 2 o 4, según la fase de cada ejecución, porque su reloj no es el de la pantalla.

## Pruebas de atajos

Fallaban porque otro programa de este equipo tiene registradas `Ctrl+Alt+Shift+F13` a `F21` (error 1409; Windows no dice cuál; Armoury Crate es un candidato sin confirmar). La app ya lo detecta y avisa. Las pruebas eligen ahora combinaciones libres en el momento. No se tocó ningún programa.

## Consecuencias y límites

- Un juego o una aplicación que de verdad cambie menos del 5 % por cuadro (animaciones pequeñas sobre un fondo fijo) entra en los clips por el plazo de cada turno: se graba la versión más reciente, con hasta unos 9 ms de margen. No se ha medido con una aplicación así.
- Una ventana capturada muy pequeña con un cursor muy grande puede superar el 5 %; entonces se comporta como antes.
- No medido: pantallas de otras frecuencias, juegos reales, Windows sin 24H2 y equipos AMD o NVIDIA de escritorio.
