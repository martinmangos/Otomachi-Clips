# ADR-049: pruebas de resistencia y temperatura del procesador

- **Fecha:** 2026-11-29; tandas de una hora el 2026-11-30
- **Estado:** Completas una tanda moderada de 30 minutos (0,18 % de cuadros perdidos en dos momentos) y otra de 60 (0,008 %), sin parones; la memoria sube pocos MB y todavía no se puede descartar una fuga lenta. No se sabe en qué paso se pierden esos cuadros. La temperatura del procesador se lee por el controlador de ASUS (aprobado por quien usa la laptop, solo lectura) y la vigilancia la usa. Falta compararla con G-Helper en pantalla. Medido en una laptop.
- **Relación:** responde en parte al pendiente de la vigilancia térmica de [ADR-043](043-presentmon-and-saturated-cost.md).

## Temperatura del procesador

Antes de estresar al máximo y sin supervisión hace falta poder medir la temperatura. Se miraron las fuentes que ya hay, sin instalar nada y sin administrador, con una carga de 60 s en los 32 hilos a prioridad baja:

| Fuente de Windows | En reposo | Con la carga | ¿Sirve? |
|---|---|---|---|
| Temperatura de la zona térmica (`_TZ.TZ00`, la única) | 27,9 °C | 27,9 °C | **No: no se mueve** |
| Límite térmico pasivo de la zona | 100 % | 100 % | No cambió |
| `% Performance Limit` y sus indicadores | 86 % / 2 | 86 % / 2 | No cambiaron |
| Consumo del procesador (*Energy Meter*, RAPL) | 10–23 W | 120 W, bajando a 100 W | Sí, pero no es temperatura |
| Temperatura de la NVIDIA | 46 °C | 59 °C | Solo la GPU |

- La clase WMI `MSAcpi_ThermalZoneTemperature` pide administrador. Probablemente es la misma zona (inferencia); no se pidió elevación para comprobarlo.
- La bajada de 120 a 100 W indica que algo reguló el consumo; no se puede saber si fue por temperatura o por un límite de energía.
- Los monitores habituales instalan un controlador de kernel propio. No se instaló ninguno.

### Lectura por el controlador de ASUS

La laptop es ASUS y tiene instalado su controlador de sistema (`AsusWmiAcpi`, firmado). G-Helper, según [su código](https://raw.githubusercontent.com/seerge/g-helper/main/app/AsusACPI.cs), lee la temperatura del procesador abriendo `\\.\ATKACPI` y pidiendo el identificador `0x00120094` con la orden de lectura (`DSTS`); cambiar ajustes usa otra orden (`DEVS`).

`tools/profiling/Get-CpuTemperature.ps1` es un lector propio (no copia código de G-Helper, que es GPL):

- **Solo puede leer:** la orden y el identificador están fijos en el código y no hay parámetros que los cambien.
- **Con menos permisos que G-Helper:** abre el controlador solo para lectura; el código de control admite cualquier acceso. Funciona sin administrador y no instala nada.
- Descarta respuestas fuera de 1–125 °C y entonces no devuelve nada.
- ASUS no documenta la interfaz. Solo sirve en equipos ASUS, como herramienta de pruebas: **no va en la app**.

### ¿Es una temperatura de verdad?

La misma carga de 60 s, leyendo cada ≈4 s:

| Momento | Procesador | Consumo |
|---|---|---|
| Reposo | 64–65 °C (83 °C en la primera lectura) | 9–21 W |
| Primeros segundos de carga | 93–96 °C | 113–120 W |
| Resto de la carga | **95 °C fijos** | baja de 106 a 92 W |
| Después | 79 → 72 °C | 8–32 W |

Sube y baja con la carga. Quedarse en 95 °C mientras el consumo desciende indica que el equipo regula la potencia para sostener esa temperatura, y explica la bajada de 120 a 100 W de antes (inferencia). **No se ha comparado todavía con otra lectura simultánea:** falta verla junto a G-Helper.

## Vigilancia térmica

`Watch-Thermals.ps1` registra la temperatura y el consumo del procesador y detiene el banco, con dos lecturas seguidas, a partir de **97 °C**. Intel fija un máximo (TJUNCTION) de [100 °C para el i9-14900HX](https://www.intel.com/content/www/us/en/products/sku/235995/intel-core-i9-processor-14900hx-36m-cache-up-to-5-80-ghz/specifications.html); 95 °C no sirve como límite porque es donde la laptop trabaja a plena carga. Para otro procesador, `-CpuLimitCelsius`.

Con `-RequireCpu`, no poder leer la temperatura también detiene el banco. Probado: marcha normal, parada con un límite puesto adrede en 60 °C, parada al pedir un controlador inexistente y, sin `-RequireCpu`, marcha sin esa columna. La vigilancia solo termina la carga: no cambia ventiladores, frecuencias ni límites, y la protección del firmware sigue igual.

**Regla:** ninguna prueba de estrés máximo y prolongado sin supervisión hasta comparar la lectura con G-Helper; después, siempre con `-RequireCpu`. Las tandas largas con carga moderada se pueden hacer ya.

## Prueba de resistencia

`otomachi-bench soak` hace una sola grabación larga (hasta 240 min):

- Cada 5 s anota memoria, handles, hilos y CPU del motor, también en `samples.csv`.
- Cada cierto tiempo comprueba que el motor sigue grabando y guarda un clip.
- Valida los clips **al terminar**, para no cargar el PC mientras mide, y borra los correctos.
- Lista los parones (una etapa de 100 ms o más, o un intervalo sin entregas) y cuánto hacía del guardado anterior.
- Se detiene sola si el motor supera 2 GB de memoria privada, si quedan menos de 2 GB de disco, si deja de grabar o si deja de responder. El motor y la carga mueren con ella.
- El informe se reescribe tras cada guardado. El cambio por hora solo se da a partir de 15 minutos.

`benchmarks/scenarios/soak.toml`: carga a 60 fps que deja margen a la GPU, grabando a 60 sin audio. El audio del sistema grabaría todo lo que suene en el PC, llamadas incluidas; las sesiones largas con audio son otra prueba.

### Ejecución corta

3 minutos, 4 clips validados sin fallos, 0 parones en 179 intervalos, 0 huecos y 0 codificaciones lentas. De 3.489 cuadros, ninguno repetido y 1 de la carga sin grabar. Memoria privada 302 → 304 MB. NVIDIA a 53 °C como máximo; procesador 34 W de media y 83 W de máximo (la serie incluye la validación final). **Solo demuestra que la herramienta funciona:** tres minutos no dicen nada sobre fugas ni estabilidad.

### Primera tanda de 30 minutos

Carga moderada, vigilancia con `-RequireCpu`. Completa, sin errores ni avisos.

| | Resultado |
|---|---|
| Memoria privada del motor | 303 → 306 MB (máximo 317; +2,3 MB/h) |
| Handles / hilos | 542 → 534 / 44 → 41 |
| CPU del motor | ≈15 % de un núcleo (máximo 25 %) |
| Guardar | mediana 91 → 97 ms; máximo 400 ms (el último) |
| Parones, huecos, codificaciones lentas | 0 en 1.780 intervalos |
| Clips | 15 de 15 válidos; 13 sin un solo repetido ni pérdida |
| Temperaturas grabando | procesador: mediana 69, p95 84, máximo 95 °C; NVIDIA 60 °C |
| Lecturas del procesador | 307 de 307 |

Media hora no descarta una fuga lenta. Al validar los clips, después de grabar, el procesador llegó a 95 °C.

**Se perdieron 24 cuadros de ≈13.060 (0,18 %)**, todos en dos clips:

| Clip guardado en | Sin grabar | Repetidos | |
|---|---|---|---|
| 840 s | 5 | 5 | |
| 1.200 s | 19 | 151 | la carga avanzó ≈51 fps en esos 15 s: ≈132 repetidos eran obligados |

- En toda la tanda, el motor tomó 88 cuadros más de 33,3 ms después de capturados, la espera de [ADR-047](047-late-frames.md). Todos en los minutos 13, 14 y 19, los de las pérdidas.
- En esos dos momentos el consumo del procesador pasó de ≈18 W a 46–57 W sin que subiera el del motor: **algo más cargó el PC** (inferencia). No se registró qué.
- Es compatible con el mecanismo de ADR-047, con retrasos mayores que la espera (inferencia: el descarte en la captura no se anota).
- Una subida parecida, de los segundos 971 a 1.111 (88–95 °C), no perdió ningún cuadro: más carga no basta para que ocurra.
- Los parones de 100–170 ms de ADR-036 no aparecieron.

**La herramienta no bastaba para explicarlo** y borraba la lista de cuadros de cada clip. Ahora la conserva, guarda cuándo presentó cada cuadro la carga y anota cada 5 s cuánta CPU y GPU 3D usa todo lo demás (sin el motor, la carga ni el compositor; solo totales, sin nombres de programas). El informe lo pone junto a cada clip con pérdidas. Un minuto de grabación confirmó que esos datos se escriben.

### Tanda cortada a los 33 minutos

La primera tanda de 60 minutos se interrumpió. A los 32,8 min la captura pasó de 2560×1440 a 1920×1200 (la resolución de la pantalla de la laptop); 13 s después Windows registró el cierre de la sesión y enseguida entró en suspensión. No hay eventos de error ni críticos, ni reinicios del controlador de video, en los minutos anteriores. **No se sabe qué lo inició.**

- Hasta el cambio: 16 de 16 clips válidos (validados después con `otomachi-bench validate`; el `soak` solo lo hace al terminar). De 13.934 cuadros, 1 repetido y 1 sin grabar. Memoria privada 301 → 305 MB (máximo 318). 0 parones en 1.940 intervalos. Procesador 79 °C y NVIDIA 54 °C como máximo.
- La NVIDIA estuvo todo el rato a ≈15,5 W y 1.605 MHz; en las otras tandas, ≈1,3 W y 210 MHz. Causa desconocida.
- Ante el cambio de resolución el motor creó otro codificador y anotó que la ventana anterior seguía disponible. No se intentó guardar después, así que no está comprobado.
- `frames.csv` se escribe al terminar la carga: una tanda cortada no lo tiene.

### Tanda de 60 minutos

La misma carga, repetida entera. Completa, sin errores ni avisos.

| | Resultado |
|---|---|
| Memoria privada del motor | 303 → 306 MB (máximo 320; +2,7 MB/h) |
| Handles / hilos | 538 → 533 / 43 → 41 |
| CPU del motor | 20 % de un núcleo al principio y 17 % al final (máximo 33 %) |
| Guardar | mediana 84 → 90 ms; máximo 146 ms |
| Parones y huecos | 0 en 3.555 intervalos; la etapa más lenta, 67,5 ms |
| Codificaciones lentas | 4, todas entre los minutos 54 y 60 |
| Clips | 30 de 30 válidos |
| Cuadros de la carga | de 26.467: 2 repetidos y 2 sin grabar (0,008 %) |
| Temperaturas grabando | procesador: mediana 66, p95 74, máximo 88 °C; NVIDIA 57 °C |
| Lecturas del procesador | 589 de 589 |

Al validar, el procesador volvió a 95 °C.

**Memoria.** En las tres tandas termina 3–4 MB por encima de como empieza. La recta desde el minuto 2 da +2,2 a +2,7 MB/h, pero desde el minuto 10 va de +0,7 a +3,5, con escalones, vaivenes de 1–2 MB y picos de unos 15 MB que se van. **No se distingue una fuga lenta de esa variación;** una tanda de 2 a 4 horas debería aclararlo.

**Otra carga.** El motor tomó 13 cuadros con más de 33,3 ms de retraso (88 en la de 30 minutos); 12 entre los minutos 54 y 60, cuando todo lo demás usó más CPU (hasta 366 % de un núcleo). No basta para explicarlo: en los primeros minutos llegó a 625 % sin ningún retraso. No se sabe qué era.

Ese retraso, aquí y en la tanda de 30 minutos, se mide desde el origen de la línea de tiempo del motor, que es cuando llegó el primer cuadro y no cuando se capturó: es relativo, y el real es algo mayor (se deduce del código; no se midió cuánto).

#### Qué pasó con los cuadros perdidos

Las dos pérdidas tienen la misma forma, que también tuvo la de la tanda cortada: un cuadro repetido y otro que falta a 8–9 cuadros.

| Clip guardado en | La carga | El motor |
|---|---|---|
| 2.640 s | tardó 48,5 ms en presentar un cuadro y mandó los tres siguientes casi juntos: la repetición viene de ella | 9 cuadros después recibe dos imágenes separadas 22 ms, y falta una |
| 3.600 s | presentó un cuadro 4,3 ms tarde y el siguiente a los 12,4 ms | ahí, el mismo salto de 22 ms; en esos segundos toma un cuadro con más de 33,3 ms de retraso |

- **El control de ritmo no descartó ningún cuadro en toda la hora.** Los dos que faltan no llegaron hasta él.
- Antes de él, la capa de captura descarta sobrantes y cambios pequeños: en un segundo normal Windows entrega unos 15 cuadros más de los que se usan. Esos descartes no se anotan uno por uno, así que **no se puede saber si Windows no entregó la imagen o la captura la descartó.**
- La hora del juego y la del motor se alinearon con el salto de 48,5 ms. Las marcas de Windows caen en refrescos de pantalla, así que fuera de ese punto la correspondencia es aproximada; la falta de la imagen la dice el propio clip.
- Que un cuadro llegue a la pantalla con 2 o 4 refrescos en vez de 3 pasa en los 30 clips, también en los 28 sin pérdidas: por sí solo no la explica.

### Registro de lo que hace la captura

Con `OTOMACHI_METRICS_TRACE=1`, cada línea de métricas trae además `captured`: una entrada `[destino, marca, anotado]` por cada cosa que la captura hace con lo que Windows le entrega. Sin la variable no se guarda nada.

| Destino | |
|---|---|
| 0 | usada: pasa al motor |
| 1 | sobrante: se cierra sin copiar |
| 2 | cambio pequeño: queda en espera (aunque además sobrara) |
| 3 | el cambio en espera que el motor acaba usando |
| 4 | un cambio en espera que se suelta sin usar |

`marca` es la hora que Windows pone a la imagen y `anotado`, cuándo la tomó la captura; las dos en el contador de rendimiento (unidades de 100 ns), el mismo reloj que `frames.csv`. Cada llegada tiene un 0, 1 o 2; los 3 y 4 son el final de un 2.

**Comprobado en 1 minuto de grabación** (4.649 usadas), moviendo el cursor unos 20 s:

- En las 77 líneas, las llegadas anotadas son las entregas que contaba la captura, y las usadas, los cuadros que contaba el motor.
- 1.564 en espera = 1 usada + 1.563 soltadas.
- De 4.650 imágenes del control de ritmo, 4.649 están en el registro con un mismo desfase. La otra es el cambio pequeño que el motor usó: lleva la hora del hueco que llena, no la suya.
- **Las entregas de más eran casi todas cambios pequeños:** 1.564 frente a 1 sobrante; unos 15 por segundo en reposo y 30 con el cursor en movimiento. No se sabe si en las tandas anteriores fue igual.
- Cinco entradas del primer segundo se anotaron unos 500 ms después de su marca: la captura ya recibía mientras arrancaba la codificación.

**Qué permite y qué no:**

- Ante una imagen que falta, se mira si en ese hueco hay una entrega que no pasó al motor (1, 2 o 4) o no hay ninguna.
- «Ninguna» no distingue que Windows no la compusiera de que no tuviera dónde ponerla porque sus 6 búferes estaban ocupados; `anotado − marca` dice si en ese momento la captura iba atrasada.
- Un cambio pequeño en el hueco puede ser ajeno al juego: en reposo llegan unos 15 por segundo.
- La marca no dice qué cuadro del juego es. Emparejando cada cuadro de un clip con las imágenes entre su presentación y la siguiente, con un desfase fijo, salen una a una 876 de 876, 840 de 876 y 759 de 877: el retraso de composición cambia durante la grabación.

## Pendiente

- Una tanda larga con este registro, para saber dónde se pierden los cuadros.
- Comparar la lectura con la de G-Helper. En un equipo que no sea ASUS sigue sin haber temperatura del procesador.
- Las tandas de 2 y 4 h, las sesiones largas con audio y atribuir los parones de 100–170 ms de [ADR-036](036-small-changes-do-not-take-slots.md), que no aparecieron en ninguna tanda.
