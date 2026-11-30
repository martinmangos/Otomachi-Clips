# ADR-049: pruebas de resistencia y temperatura del procesador

- **Fecha:** 2026-11-29
- **Estado:** Herramienta lista y probada en 3 minutos. Cómo leer la temperatura del procesador está **pendiente de decidir**. Medido en una laptop.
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

### Una fuente disponible, sin usar

La laptop es ASUS y tiene instalado su controlador de sistema (`AsusWmiAcpi`, firmado). G-Helper, según [su código](https://raw.githubusercontent.com/seerge/g-helper/main/app/AsusACPI.cs), lee la temperatura del procesador abriendo `\\.\ATKACPI` y pidiendo el identificador `0x00120094` con la orden de lectura (`DSTS`); cambiar ajustes usa otra orden (`DEVS`). Si falla, recurre a la zona térmica de Windows, la que aquí no sirve.

- No instala nada. No se ha comprobado si funciona aquí ni si necesita administrador.
- ASUS no documenta esa interfaz, y abrirla pide acceso de lectura y escritura aunque solo se lea.
- Solo serviría en equipos ASUS, como herramienta de pruebas: no iría en la app.

## Vigilancia térmica

`Watch-Thermals.ps1` registra ahora el consumo del procesador. Sigue **sin proteger al procesador**: solo detiene el banco por la GPU NVIDIA o por el límite pasivo de Windows, que en la prueba no reaccionó. La protección del procesador es la de su firmware, que no se toca.

**Regla mientras no se lea su temperatura:** ninguna prueba de estrés máximo y prolongado sin supervisión. Sí se pueden hacer tandas largas con una carga moderada.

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

## Pendiente

- Decidir cómo leer la temperatura del procesador.
- Las tandas largas (30–60 min; 2 y 4 h), las sesiones largas con audio y atribuir los parones de 100–170 ms de [ADR-036](036-small-changes-do-not-take-slots.md).
