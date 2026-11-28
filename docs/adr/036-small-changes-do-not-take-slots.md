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

## Consecuencias y límites

- Un juego o una aplicación que de verdad cambie menos del 5 % por cuadro (animaciones pequeñas sobre un fondo fijo) entra en los clips por el plazo de cada turno: se graba la versión más reciente, con hasta unos 9 ms de margen. No se ha medido con una aplicación así.
- Una ventana capturada muy pequeña con un cursor muy grande puede superar el 5 %; entonces se comporta como antes.
- No medido: pantallas de otras frecuencias, juegos reales, Windows sin 24H2 y equipos AMD o NVIDIA de escritorio.
