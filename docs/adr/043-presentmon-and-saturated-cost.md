# ADR-043: PresentMon en el banco y coste con la GPU saturada

- **Fecha:** 2026-11-29
- **Estado:** Aplicado (herramientas). Medido en una laptop.
- **Relación:** amplía el banco de [ADR-035](035-benchmark-harness-and-frame-pacing.md); mide de nuevo [ADR-038](038-no-copy-of-captured-frames.md) y corrige una conclusión de [ADR-039](039-comparison-with-obs.md).

## Contexto

El banco medía solo el intervalo entre `Present` de la carga, no lo que llega a la pantalla, ni el trabajo del compositor de Windows. PresentMon y WPR necesitan permisos de administrador.

## Decisión

- **Solo se eleva PresentMon.** `tools/profiling/Start-PresentMon.ps1` comprueba SHA-256 y firma de Intel sin elevar y lanza el propio ejecutable con `RunAs` (el aviso de Windows muestra «Intel Corporation»). Ningún script se ejecuta elevado. El primer intento, que elevaba un PowerShell de la Tienda, no llegó a arrancar y se descartó; los dos scripts anteriores se borraron. Graba un tiempo fijo y termina solo: sin elevar no se puede parar antes. El CSV queda bloqueado hasta entonces.
- **El banco guarda por prueba** la ventana medida en el reloj QPC y los identificadores de la carga y la grabadora (`trace` en `results.json`). `tools/compare/presentmon.py` cruza la traza con esos datos y compara condiciones por parejas (IC 95 % bootstrap).
- **Vigilancia térmica sin administrador:** `tools/profiling/Watch-Thermals.ps1` (ver [benchmarks/README.md](../../benchmarks/README.md)). Límite conocido: en este portátil la temperatura de zona de Windows no cambió (27,9 °C en las 634 lecturas) y no se lee la del procesador. Queda pendiente resolverlo antes de las pruebas de estrés largas.

### Validación de PresentMon

Contra el registro propio de la carga (condiciones A y D):

| Medida | PresentMon frente a la carga |
|---|---|
| Número de cuadros | 5209 / 5208 y 6885 / 6884 |
| Hora de cada `Present` (QPC) | diferencia mediana +0,006 y +0,009 ms |
| Intervalo entre `Present` | diferencia mediana 0,0000 ms; el 99 % a menos de 0,05 ms |
| Tiempo de GPU por cuadro | 6,51 / 6,44 y 6,77 / 6,63 ms |
| Hora en pantalla frente a las estadísticas DXGI | PresentMon ≈ 3 ms más tarde (p1 0,1–0,2; p99 5,5) |

Límites:

- El tiempo de `Present` a pantalla es una **estimación por software**, no la latencia desde el ratón o el teclado (esa columna aparece como `NA` en este equipo).
- La GPU de `dwm.exe` que da PresentMon es la de **sus presentaciones**. Con la carga en *independent flip*, DWM casi no presenta, así que su trabajo para entregar la captura puede quedar fuera. Los contadores de GPU de Windows son el total, pero no separan DWM de otros procesos.
- Por lo mismo, no sirve para saber a qué ritmo compone Windows (6 presentaciones por segundo sin grabar).

## Medida

Carga `igpu-sin-limite` en la Intel (GPU al 99–100 %), 60 fps, H.264 16 000 kbps, replay de 15 s, sin audio en la app (OBS añade una pista en silencio). 6 s de calentamiento y 30 s medidos, orden barajado. 10 parejas a 1080p y 5 a 720p.

| Condición | |
|---|---|
| A | sin grabar |
| B | app abierta sin grabar |
| C | motor anterior a ADR-038 (`86750b2`) |
| D | motor actual |
| E | OBS 32.1.0, ajuste por defecto, captura de ventana WGC en la NVIDIA con NVENC (lo que hace si no se le asigna GPU) |

65 pruebas sin errores y 80 clips validados. La GPU NVIDIA llegó como máximo a 66 °C (a 21 °C de su límite). PresentMon cubrió las 65 ventanas medidas. En las cinco condiciones la carga se presentó siempre como *Hardware Composed: Independent Flip* y sin copias entre adaptadores.

### 1080p

| | A | B | C | D | E |
|---|---|---|---|---|---|
| fps de la carga | 153,3 | 151,3 | 130,6 | **136,7** | 130,7 |
| fps perdidos frente a A | | 1,3 % (ruido) | 14,8 % | **10,8 %** | 14,7 % |
| 1 % low entre `Present` | 117,7 | 114,5 | 89,2 | 103,6 | 55,4 |
| 1 % low **en pantalla** | 120,3 | 117,5 | 90,2 | **105,0** | 85,1 |
| p99 del intervalo en pantalla (ms) | 7,97 | 8,41 | 10,36 | 9,04 | 11,37 |
| `Present` a pantalla, mediana (ms, estimado) | 25,7 | 25,9 | 30,3 | 29,0 | 27,6 |
| Cuadros repetidos en los clips (mediana) | | | 0,00 % | **0,00 %** | 7,05 % |

Diferencias pareadas (IC 95 %):

- **B − A:** −2,0 fps [−5,0, +0,04]: la app abierta no tiene un coste medible.
- **D − C:** +6,1 fps [+5,5, +6,8] y +14,8 fps de 1 % low en pantalla [+11,1, +18,5]: lo que aportó ADR-038.
- **D − E:** +6,0 fps [+3,7, +8,9] y +19,9 de 1 % low en pantalla [+13,0, +28,1].
- **E − D en `Present` a pantalla:** −1,4 ms [−1,7, −1,1]: la estimación de OBS es algo menor.

### 720p

| | A | D | E |
|---|---|---|---|
| fps de la carga | 146,4 | 137,0 (−6,4 %) | **139,7 (−4,6 %)** |
| 1 % low entre `Present` | 106,9 | 101,0 | 63,3 |
| 1 % low en pantalla | 107,9 | 103,2 | **108,4** |
| Cuadros repetidos en los clips (mediana) | | **0,00 %** | 8,50 % |

**A 720p OBS cuesta menos que la app:** E − D = +2,7 fps [+2,0, +3,3] y +5,2 de 1 % low en pantalla [+3,6, +6,3].

### Corrección a ADR-039

ADR-039 decía que, sin límite de fps, el 1 % low era peor con OBS. Se medía el intervalo entre `Present` de la carga. En pantalla, que es lo que se ve, la diferencia es mucho menor a 1080p (20 fps en vez de 48) y **se invierte a 720p**. Con OBS, la carga entrega cuadros a ráfagas que la cola de presentación (unos 4 cuadros) absorbe. Un juego con la cola corta podría notarlo; no se ha comprobado.

## En qué se va el coste

El periodo de cada cuadro de la carga se divide en su propio trabajo de GPU y el resto (media por cuadro, ms):

| | A | B | C | D | E |
|---|---|---|---|---|---|
| 1080p: trabajo propio | 6,44 | 6,47 | 6,92 | 6,92 | 6,51 |
| 1080p: fuera de la GPU | 0,08 | 0,15 | 0,74 | 0,39 | 1,15 |
| 720p: trabajo propio | 6,72 | | | 7,02 | 6,75 |
| 720p: fuera de la GPU | 0,11 | | | 0,28 | 0,41 |

- **D a 1080p (0,79 ms más por cuadro):**
  - **El 61 % es que la carga tarda más en dibujar lo mismo** (+0,48 ms [+0,46, +0,51]; a 720p, +0,30). La app no usa el motor 3D, así que no es una cola. Posible causa, sin aislar: los motores de vídeo (conversión ≈6 % y codificación ≈14 %) comparten con la GPU 3D la memoria y el presupuesto de energía. No se ha medido la frecuencia de la Intel.
  - **El 39 % es esperar** (+0,31 ms). Por segundo, la espera coincide con el uso del motor 3D de la Intel por procesos que no son ni la carga ni la grabadora: 54 ms/s esperando frente a 49 ms/s de «otros» (A: 12 frente a 11). A 720p, 39 frente a 34. Posible causa, sin aislar: Windows copia la ventana capturada para entregarla.
- **C frente a D:** el trabajo propio es igual (+0,01 [−0,02, +0,03]) y toda la diferencia es espera. La copia que se quitó ocupaba un 4,2 % del motor 3D (42 ms/s), y la espera bajó 43 ms/s. Es la comprobación más directa de que ese reparto funciona.
- **E (OBS en la NVIDIA):** la carga apenas dibuja más lento (+0,07 ms) pero espera mucho más (+1,07 ms). En la Intel, «otros» suben a 110 ms/s y quedan 39 ms/s sin usar. En la NVIDIA, «otros» suben unos 14 puntos, y las presentaciones de `dwm.exe` suman 316 ms/s entre las dos GPU (8 sin grabar). Hipótesis: capturar en la NVIDIA una ventana dibujada en la Intel obliga a Windows a trabajar entre adaptadores. Encaja con la topología (DXGI asigna las dos pantallas de esta laptop a la Intel); se comprobará con las rutas Intel/NVIDIA.

Esto es una descomposición con correlaciones fuertes, no una prueba causal: la separación por etapas es el siguiente paso.

## Notas

- El motor registra algunas presentaciones (`Composed: Flip`, sin tamaño) en ráfagas: 3 por segundo en D a 1080p y ninguna a 720p. El motor no crea ventanas; no se ha explicado.
- El coste de D (10,8 %) es algo menor que en tandas anteriores (11,2–13,5 %). Solo se comparan condiciones de la misma tanda.
- Una sola laptop, carga sintética, sin audio y solo con el ajuste de OBS por defecto en NVIDIA. Faltan los cinco perfiles gráficos, las cargas a 60 fps fijos y OBS en la Intel con PresentMon. ShadowPlay no está instalado. Xbox Game Bar necesitaría activar la grabación en segundo plano en Windows, y no se ha cambiado.
