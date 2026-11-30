# ADR-047: cuadros que llegan tarde, y el reloj de 165 Hz

- **Fecha:** 2026-11-29
- **Estado:** Causa probable identificada y corregida; sin regresiones atribuibles en cadencias. La mejora en grabaciones es demasiado pequeña para demostrarse. Medido en una laptop.
- **Relación:** responde al pendiente de [ADR-038](038-keep-captured-frames.md); ajusta la espera de [ADR-036](036-small-changes-do-not-take-slots.md).

## El reloj de composición

La pantalla principal admite 59, 60, 85, 120, 165 y 180 Hz; la integrada, 60 y 165. Medido con la sonda (marcas distintas por segundo), cambiando solo la principal con `tools/profiling/Invoke-AtRefreshRate.ps1` (modos admitidos, temporales y restaurados):

| Pantalla principal | Windows compone la captura a |
|---|---|
| 180 Hz, antes de tocar nada | 165,1 Hz |
| 165 Hz | 165,8 Hz |
| 120 Hz | 165,8 Hz |
| 59 Hz | 165,6 Hz |
| 180 Hz, recién restaurada | 180,4 Hz |

Los 165 Hz coinciden con la pantalla integrada (es una inferencia). No se sabe por qué a veces compone a 165 con la principal a 180. Ahora se pueden provocar.

## 165 Hz no era la causa

`benchmarks/scenarios/late-frames.toml` (carga a 60 fps que satura la Intel y baja a ≈53), 5 repeticiones en cada reloj, con el registro de decisiones del motor:

| Composición | Clips | Cuadros de la carga que faltaron |
|---|---|---|
| 165 Hz | 10 | **0** de 8.704 |
| 180 Hz | 10 | 3 de 8.561 |

## Lo que pasó en esos tres

Los tres tienen la forma de la anomalía de ADR-038: el clip repite el cuadro X y salta al X+2. El patrón de cuadros nuevos y repetidos del clip coincide al 100 % con el registro del motor, y de ahí:

1. El cuadro X+1 se capturó, según la hora estimada, unos 2 ms antes de su turno.
2. Los cuadros vecinos llegaron al motor unos 20 ms después de capturados. El turno se repitió ≈18 ms después de su hora (se esperaba un intervalo, 16,7 ms).
3. El registro no tiene ninguna decisión sobre X+1. En esa prueba, Windows entregó exactamente 3 cuadros que el motor no tomó, los mismos que faltaron.

**Inferencia:** X+1 llegó justo después de la repetición, ya contaba como anterior a lo que se esperaba, y la captura lo descartó como sobrante. Ese descarte no se anota. La hora estimada de X+1 sale de la mediana entre las marcas de captura y los `Present` de la carga (dispersión típica 1,4 ms; p99 ≈ 9 ms).

## Decisión

**No repetir antes de 33 ms** de la hora del turno: la espera es la mayor entre 33,3 ms, un intervalo y 1,5 refrescos. A 60 fps son dos intervalos en vez de uno. Las marcas de tiempo del clip no cambian. En un replay la espera no se ve; los últimos milisegundos tardan hasta ≈17 ms más en entrar al búfer.

Una prueba reproduce el caso (entregas 20, 24 y 28 ms tarde): fallaba antes y pasa ahora.

**Alternativa descartada sin medir:** que el regulador acepte el cuadro atrasado después de repetir. Al ponerlo en el turno siguiente, la rejilla queda un turno por delante y los siguientes también parecen adelantados; haría falta otro estado para deshacer ese desfase.

## Antes y después en grabaciones

Carga saturada a ≈53 y ≈57,5 fps, 6 parejas cada una, composición a 180 Hz: 24 pruebas, 48 clips, sin errores.

| | ≈53 fps, antes | ≈53 fps, después | ≈57,5 fps, antes | ≈57,5 fps, después |
|---|---|---|---|---|
| Cuadros de la carga que faltaron | 2 | **0** | 1 | **0** |
| Repetidos en el clip | 12,65 % | 12,18 % | 4,31 % | 3,75 % |
| Repetidos obligados por los fps de la carga | 12,63 % | 12,15 % | 4,35 % | 3,73 % |
| De la captura a que el motor la toma, p50 / p99 (ms) | 9,5 / 30,2 | 10,1 / 32,6 | 7,1 / 30,0 | 7,0 / 24,9 |
| CPU del motor (% de un núcleo) | 16,3 | 14,5 | 15,9 | 14,3 |

- **3 contra 0 no demuestra la mejora.** De las tres pérdidas de la versión anterior, una tiene la forma descrita, con una entrega sin tomar. Las otras dos salieron en una prueba con 102 entregas sin tomar y tienen la repetición dos cuadros antes del salto, no justo antes; su causa no está establecida.
- **La tanda original** (54 cuadros de 8.591) no se repitió hoy ni con la versión anterior. Tenía la misma forma, pero no se guardó el registro del motor: no se puede asegurar que fuera la misma causa.
- **No se observó coste.** Los repetidos siguen en el mínimo que obligan los fps de la carga y la demora de las entregas no crece de forma apreciable. Los fps de la carga no cambian (+0,3 [−0,1, +0,7] y +0,4 [−0,2, +1,3]); el 1 % low mejoró 2,3 fps [0,6, 4,0] a ≈53 y no cambió de forma clara a ≈57,5.
- Con la regla nueva, la mayoría de los huecos se rellenan cuando llega el cuadro siguiente, en vez de repetirse al vencer la espera.

## Cadencias y grabación a 120 fps

Antes y después en la misma tanda, composición a 180 Hz, sin errores, GPU NVIDIA a 66 °C como máximo.

**Grabando a 60** (`cadences.toml`; 30 y 50 fps de una tanda anterior, de 59 a sin límite de esta; 1 prueba por caso): en las dos versiones faltan y se repiten los cuadros que obliga cada cadencia. A 60 fps, antes faltó 1 cuadro y después ninguno.

Con fuentes rápidas la **regularidad** (cuadros de la carga que avanza la imagen entre dos del clip) salió distinta según el caso, en los dos sentidos: en el paso ideal, a 120 fps 60 % antes y 72 % después; a 165 fps, 61 % y 41 %; a 180 fps, 2 % y 33 %. **No viene del cambio:** en esas pruebas la espera solo llegó a influir en unos 6 a 10 de cada ≈1.800 cuadros (repeticiones y rellenos, arranque incluido), igual en las dos versiones. Es variación entre pruebas; ADR-036 midió 38 % a 180 fps.

**Grabando a 120**, 720p, 2 parejas por caso: con fuentes de 60, de 120 y una saturada a ≈107 fps no faltan cuadros y los repetidos son los obligados (la saturada, con diferencias de hasta 0,4 puntos).

Con una fuente de 180 fps hay **dos comportamientos que ya existían**, con las dos versiones:

| Prueba | Entregas por segundo | Repetidos en los clips (no obligados) |
|---|---|---|
| Antes, 1ª | 191 | 0 % |
| Antes, 2ª | 124 | 7,8–8,0 % |
| Después, 1ª | 120 | 8,8–10,4 % |
| Después, 2ª | 178 | 0,4–0,6 % |

Los repetidos acompañan al ritmo de entregas que queda en cada prueba (el intervalo adaptativo de ADR-035), no a la versión. **Queda pendiente** junto con la regularidad.

La primera tanda de cadencias se interrumpió: otro programa, ajeno a las pruebas, empezó a usar la NVIDIA, la llevó a 85 °C y la vigilancia térmica detuvo el banco.

## Límites

Una laptop y carga sintética. De las cadencias hay una sola prueba por caso, y a 120 fps, dos parejas a 720p.
