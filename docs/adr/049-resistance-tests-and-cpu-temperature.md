# ADR-049: pruebas de resistencia y temperatura del procesador

- **Fecha:** 2026-11-29
- **Estado:** Una tanda moderada de 30 minutos completa, sin fugas visibles ni parones; 0,18 % de cuadros perdidos en dos momentos, sin causa identificada. La temperatura del procesador se lee por el controlador de ASUS (aprobado por quien usa la laptop, solo lectura) y la vigilancia la usa. Falta compararla con G-Helper en pantalla. Medido en una laptop.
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

**La herramienta no bastaba para explicarlo** y borraba la lista de cuadros de cada clip. Ahora la conserva, guarda cuándo presentó cada cuadro la carga y anota cada 5 s cuánta CPU y GPU 3D usa todo lo demás (sin el motor, la carga ni el compositor; solo totales, sin nombres de programas). El informe lo pone junto a cada clip con pérdidas. Compila y pasa sus pruebas; **falta usarlo en una grabación real.**

## Pendiente

- Comparar la lectura con la de G-Helper. En un equipo que no sea ASUS sigue sin haber temperatura del procesador.
- Las tandas más largas (60 min; 2 y 4 h), las sesiones largas con audio y atribuir los parones de 100–170 ms de [ADR-036](036-small-changes-do-not-take-slots.md).
