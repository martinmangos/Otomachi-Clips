# ADR-035: banco de pruebas medible y cuadros repetidos en los clips

- **Fecha:** 2026-11-28
- **Estado:** Implementado el banco y la corrección de ritmo. Probado en una laptop. El caso del cursor sobre la zona capturada sigue sin confirmar.
- **Relación:** ajusta [ADR-026](026-capture-pacing-and-gpu-path.md) (`MinUpdateInterval` de medio intervalo) y [ADR-027](027-capture-120-fps.md)/[ADR-030](030-gap-backfill-and-padding.md) (margen del regulador).

## Contexto

No había forma repetible de comparar dos versiones. `scripts/benchmark.ps1` necesita un juego, PresentMon y una consola de administrador, y no mira los clips. Las estadísticas del motor decían 60 fps codificados sin huecos.

## Decisión 1: banco de pruebas propio

`tools/gpu-workload` y `tools/benchmark-runner` (`otomachi-bench`) son herramientas de desarrollo. No se instalan ni forman parte del proceso residente. Uso en [benchmarks/README.md](../../benchmarks/README.md).

- **Carga:** ventana D3D11 propia, con semilla, calibrada a un tiempo de GPU o sin límite. No es un juego y sus cifras no son FPS de ningún juego.
- **Marcador:** cada cuadro dibuja su número en una franja de 36 celdas con bits de comprobación. El validador lo lee en el clip ya guardado y cuenta cuadros repetidos, perdidos y desordenados.
- **Clips:** FFprobe y decodificación completa con FFmpeg: contenedor, fotograma clave inicial, marcas crecientes, duración y marcador.
- **Validación fuera de la ventana:** los clips se revisan después de medir. Hasta la tanda de 5 parejas se revisaban dentro, lo que cargaba la CPU durante la medición en C y en D por igual.
- **Condiciones:** A sin la app, B abierta sin grabar, C versión anterior, D versión nueva. Orden barajado con semilla en cada repetición. Diferencias pareadas con intervalo bootstrap del 95 %; "claro" solo si excluye 0 con 3 pares o más.
- **GPU:** contadores `\GPU Engine(*)\Utilization Percentage` por motor y proceso, sin administrador.
- **Aislamiento:** el motor de prueba usa su propio pipe y su propia configuración; todo cuelga de un Job Object que lo cierra al terminar.
- **Motor:** con `OTOMACHI_METRICS=<archivo>` escribe una línea por segundo con tiempos por etapa. Sin la variable no hace nada. `OTOMACHI_METRICS_TRACE=1` añade las decisiones de ritmo y qué hizo la captura con cada entrega ([ADR-049](049-resistance-tests-and-cpu-temperature.md)).

### Definiciones

- **1 % low:** 1000 / media del 1 % de intervalos entre `Present` más largos.
- **Tirón:** intervalo mayor que 2 × la mediana y que la mediana + 4 ms.
- **Cuadro repetido / perdido:** el marcador del clip se repite / salta números.

### Límites

- El tiempo por cuadro es el intervalo entre `Present`, no el de pantalla. PresentMon 2.6.0 (descargado y verificado en `target\tools\`) falla con "access denied": necesita administrador o pertenecer a «Usuarios del registro de rendimiento». No se cambiaron grupos del sistema.
- No se miden temperaturas, frecuencias, energía ni la latencia hasta la pantalla.
- No valida audio ni sincronía de audio y vídeo.
- Solo se ha ejecutado en una laptop: i9-14900HX, Intel UHD y RTX 4070 Laptop, Windows 11 26200, pantalla principal a 180 Hz. La app capturó y codificó en la Intel.
- En un equipo recién configurado el sondeo de ADR-033 corre en la primera ejecución. El banco espera a que termine; sin esa espera contaminaba la medición (3D total 55 % frente a 36 %). En la app instalada ese sondeo podría causar tirones si coincide con un juego: no se ha medido.

## Decisión 2: cuadros repetidos y perdidos

### Medición

Con una fuente de 60 fps en una pantalla de 180 Hz, los clips tenían entre un 12 y un 14 % de cuadros repetidos y otros tantos de origen perdidos. El motor informaba 60 fps y 0 huecos. Una traza de las decisiones de ritmo y una simulación sobre las marcas grabadas (que reprodujo las cifras de los clips) separaron tres causas:

1. **Regulador.** Descartaba un cuadro que llegaba más de medio intervalo antes de su turno. Las marcas de captura caen en refrescos de la pantalla y se adelantan o atrasan uno o dos; el turno quedaba libre y se rellenaba repitiendo la imagen anterior.
2. **Límite de captura.** Descartaba todo cuadro a menos de medio intervalo (8,3 ms) del anterior, y `MinUpdateInterval` pedía lo mismo. Dos cuadros de refrescos seguidos distan 5,6 ms.
3. **Cursor sobre la zona capturada.** Con la captura del cursor activada y el cursor encima de la zona capturada, aunque esté quieto, Windows entregó 73–80 cuadros por segundo de una fuente de 60. Los de más repiten la imagen y ocupan turnos. Fuera de la zona, o con la captura del cursor desactivada, llegaron 60 por segundo.

### Cambios

- El regulador admite un cuadro hasta **un intervalo completo** antes de su turno. Cada cuadro admitido avanza la rejilla, así que una fuente rápida sigue limitada a los fps pedidos. Un cuadro que llega después de una repetición ocupa el turno siguiente en lugar de descartarse, y desaparece la excepción `after_repeat`, cuyo resultado el motor ya ignoraba.
- La captura descarta **antes de copiar** con la misma regla que el regulador: solo se copian los cuadros que se codifican.
- `MinUpdateInterval` **arranca en medio intervalo** (el valor anterior) y pasa a 1 ms (todas las composiciones) cuando casi no sobran entregas (1,15 o menos por cuadro usado), medido en ventanas de 1 s. Vuelve a medio intervalo si llegan 1,75 o más. Con la fuente de 60 fps pasó a «todas» en el primer segundo; con una de unos 150 fps se quedó espaciada.

### Diseños descartados

Medidos con la carga sin límite de FPS, frente a la versión anterior en la misma tanda:

| Diseño | FPS de la carga | Motivo |
|---|---|---|
| Crédito de 2 × fps copias por segundo, 1 ms fijo | −5,6 % | Copiaba hasta 120 cuadros por segundo; 3D del motor 4,2 → 6,6 %. |
| Copiar solo lo que se codifica, 1 ms fijo | −4,2 % | El motor ya gastaba menos, pero otro proceso (probablemente DWM) gastaba unos 3 puntos más. |
| Lo mismo, arrancando en 1 ms y espaciando después | −3,3 % | Espaciar con la captura en marcha reducía las entregas, pero no devolvía ese tiempo de GPU. |
| **Arrancar espaciado** (el elegido) | −0,3 % | |

No está explicado por qué el coste depende del valor con el que arranca la captura; es una observación de esta laptop.

### Resultados del diseño elegido

Intel UHD, 60 fps, pantalla a 180 Hz. «Antes» es el commit `7cede31` con la instrumentación. Todos los clips guardados decodificaron sin errores (en la tanda de 5 parejas faltó un guardado de la versión anterior: el banco no reintentaba con el pipe ocupado; ya reintenta). El motor de la tanda de 5 parejas solo difería del código final en el nivel de un mensaje de log.

| Tanda (cursor fuera salvo la última) | Cuadros repetidos, media: antes → después | Carga, después frente a antes |
|---|---|---|
| Saturada, 1080p, 3 parejas | 4,0 % (1,1–8,8) → 0,02 % | 60 fps en ambas; 1 % low −7 % |
| Saturada, repetida con 5 parejas | 1,02 % → 0,77 % (sin diferencia clara) | 60 fps; 1 % low −0,3 % y 0,1 % low +0,4 % (ruido) |
| Sin límite, 3 parejas | 1,3 % → 0,4 % (sin diferencia clara) | −0,3 % de fps; 1 % low sin diferencia clara |
| Moderada, 720p, 3 parejas | 1,18 % → 1,10 % (sin diferencia) | 60 fps en ambas |
| Cursor sobre la captura, 3 parejas | 1,07 % → 0,92 % | 60 fps en ambas |

- El −7 % de 1 % low de la primera tanda no se repitió con 5 parejas; se toma como ruido. En CPU del motor y memoria no hubo diferencias relevantes.
- **Cortes de captura.** Desde cierto momento de la sesión, los clips de **ambas** versiones tenían huecos de 5 a 10 cuadros de origen (unos 100–170 ms); en una traza se repetían cada ~10 s. No aparecían en los tiempos de la carga ni en las etapas del motor, y en las primeras tandas no ocurrían. Causa desconocida. En las tres últimas filas el ~1 % que queda coincide con el tamaño de esos huecos; en la traza del diseño elegido a 720p el regulador no descartó ningún cuadro.
- La versión anterior varía mucho de una tanda a otra (de 0,06 % a 23 % de repetidos), según cómo caen las marcas respecto a la rejilla. Las tandas en las que le fue bien no muestran mejora. Con un diseño previo (el mismo regulador y 1 ms desde el arranque), en una tanda de 720p en la que le fue mal, la media pasó de 9,6 % a 0 %.

### Cursor sobre la zona capturada: sin confirmar

> **Resuelto después en [ADR-036](036-small-changes-do-not-take-slots.md):** se reprodujo sin la app y explica la variabilidad de la versión anterior. Los diseños de esta sección y su causa 3 quedan como evidencia histórica.

En una tanda anterior (ventana de 2560×1440, cursor dentro el 100 % del tiempo) las dos versiones repetían mucho (13,6 % antes y 11,7 % con un diseño previo, entre 2 y 25 % según la prueba). En la última tanda, con el cursor también dentro, ninguna pasó del nivel de los cortes. La causa 3 (cuadros de más) está medida, pero no cuándo llega a verse en el clip. **No se da por resuelto.**

### Consecuencias

- Una fuente rápida (por ejemplo 144 fps grabados a 60) elige el primer cuadro desde el turno anterior: la imagen puede quedar hasta un intervalo (16,7 ms a 60 fps) por detrás de su marca de tiempo. No se ha medido la sincronía con el audio.
- En pantallas de 120 Hz, medio intervalo coincide con un refresco y `MinUpdateInterval` podría alternar entre sus dos valores con una fuente rápida (ADR-026 ya observó el redondeo a refrescos). No se ha probado; cada cambio queda en el log de depuración.
- Si el cursor vuelve a dar repetidos, opciones sin probar: preguntar a Windows qué zona cambió (`DirtyRegions`, solo en versiones recientes); dibujar el cursor en el motor y desactivar el de la captura; o codificar en cada turno el cuadro más reciente, como hace OBS. Quitar el cursor de los clips no es una opción.

## Pendiente

- Repetir en otros equipos (AMD, NVIDIA de escritorio, 60 y 144 Hz) y con juegos reales.
- Perfiles largos (estrés y duración), presión de CPU, memoria y disco, y marcadores de audio.
- La miniatura lee un cuadro completo de la GPU cada 2 s en el hilo de captura (peor p99 de 8 a 18 ms en estas pruebas). No se ha demostrado que cueste cuadros.
