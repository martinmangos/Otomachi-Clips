# ADR-037: cargas parecidas a juegos y coste de grabar

- **Fecha:** 2026-11-28
- **Estado:** Implementadas las cargas. El coste sobre el juego está medido y atribuido; reducirlo está pendiente.
- **Relación:** amplía el banco de [ADR-035](035-benchmark-harness-and-frame-pacing.md).

## Contexto

La carga de ADR-035 es constante y casi solo de sombreado por píxel. No muestra cómo responde la captura cuando la carga cambia, cuando manda la CPU o cuando hay presión de memoria.

## Decisión

`gpu-workload --timeline` reproduce fases en bucle (`benchmarks/timelines/*.toml`). Cada fase fija fps, carga de GPU por píxel (múltiplo de la calibrada, con variación por semilla), CPU del hilo principal, hilos de fondo, llamadas de dibujo, partículas movidas por *compute shader*, pasadas sobre destinos de 16 bits, texturas residentes (hasta 1,5 GB), subidas y copias por cuadro y la compilación de un sombreador nuevo al entrar (un parón de unos 200–300 ms en esta laptop). Hay topes que protegen el driver y la memoria. La carga informa por fase: fps, tiempos de cuadro y de GPU, CPU del proceso y memoria de video. El banco añade el uso de cada motor de GPU en cada fase y cuántos cuadros repetidos del clip muestran esa fase, junto a los que obliga su ritmo.

Escrito en D3D11 a propósito (un solo código). No cubre: colas de copia y de cómputo asíncrono de D3D12 (la Intel casi todo lo informa como 3D), *ray tracing*, lectura de disco, audio, decodificación de video a la vez, ni juegos reales. No se usó código de DirectX-Graphics-Samples (es D3D12).

## Perfiles (`benchmarks/scenarios/profiles.toml`)

Sin la app, Intel UHD a 1080p. Ninguno imita un juego concreto.

| Perfil | Rasgos medidos |
|---|---|
| competitivo | 57–129 fps sin límite; miles de llamadas de dibujo; una fase limitada por CPU (≈18 núcleos, GPU 55 %) |
| moderno | 30–60 fps; 0,35–1,1 GB de video; parón de compilación |
| aaa | 34–47 fps; GPU 100 %; 1,6–2,2 GB |
| mundo-abierto | 28–72 fps; picos de 2,7 GB; hasta ≈22 núcleos |
| saturacion | saltos de 70 % a 100 % de GPU; CPU o GPU según la fase; 30 → 45 → 144 fps |

## Resultados con la app (versión `1d3d839`, 2 repeticiones)

20 clips, todos decodifican; sin huecos de la rejilla ni codificaciones lentas. Composición a 180 Hz.

**Cuadros repetidos.** En cada fase se compararon con dos cotas de lo que obliga la fuente: por abajo, 1 − fps/60 con los fps medios; por arriba, la suma de lo que cada intervalo entre `Present` pasa de 16,67 ms (`forced.py` en los resultados). 25 de 26 fases quedan dentro o por debajo (por ejemplo, 42,4 % repetidos frente a 41,8 % obligados en la fase saturada, y 48,8 % frente a 50 % a 30 fps). La excepción es «campo» (mundo-abierto): 16,2 % frente a 13,6 % por arriba, unos 2,7 puntos sin explicar.

**Coste sobre la carga**, frente a sin la app: aaa −14 %, competitivo −18 %, moderno −15 %, mundo-abierto −20 %, saturacion −10 % de fps (2 parejas cada uno). El objetivo del 1–2 % **no se cumple** cuando la gráfica integrada es el límite. Con la carga limitada a 60 fps (ADR-035/036) no hubo pérdida.

## De dónde sale el coste

Carga constante sin límite a 1080p (`cost.toml`), 3 parejas por variante; la Intel hace la captura, la codificación y la carga.

| Variante | fps perdidos | 3D de la app | 3D de otros (probablemente DWM) | Conversión de color (VideoProcessing) | Codificador (VideoDecode) |
|---|---|---|---|---|---|
| 1080p60 (normal) | 15,6 % (14,9–16,1) | 3,9 | 5,1 | 6,1 | 14,1 |
| Sin prioridad de GPU (`OTOMACHI_NO_GPU_PRIORITY=1`) | 15,6 % | 4,0 | 6,1 | 6,0 | 14,1 |
| 30 fps | 8,1 % | 1,9 | 4,0 | 3,0 | 7,4 |
| Salida 720p | 12,5 % | 4,0 | 5,1 | 5,9 | 7,3 |
| Solo capturar (sonda, sin codificar) | ≈ 8 % | | | | |

(Columnas de motor: puntos de uso.)

- La GPU tarda lo mismo en cada cuadro de la carga (6,46 ms): el tiempo se pierde **entre** cuadros.
- No es la prioridad de GPU. El codificador va en otro motor: a la mitad de su uso (720p), el coste apenas baja. *(Corregido en [ADR-044](044-cost-by-stage.md): codificar cuesta cerca de un tercio, porque la carga dibuja más lento mientras tanto.)*
- En 1080p60 y 30 fps, la pérdida se parece a la suma de 3D de la app, 3D de otros y conversión de color (15,1 frente a 15,6; 8,9 frente a 8,1); a 720p la suma sobrestima (15,0 frente a 12,5). Es una correlación, no una prueba de que esos motores compartan hardware.
- La cifra de «solo capturar» incluye la lectura que hace la sonda en cada entrega; es una cota alta de la captura sola.

## Siguiente paso (hipótesis, sin probar)

1. *(Hecho en [ADR-038](038-keep-captured-frames.md): de 17,1 % a 13,5 %.)* **Quitar la copia intermedia.** Hoy cada cuadro se copia entero a una textura propia y desde ella se convierte a NV12. Convertir directamente desde el cuadro de la captura (y repetir reutilizando el NV12) quitaría parte de los 3,9 puntos de la app. Requiere cambiar cómo se retienen los cuadros.
2. **Pedir menos entregas** con fuentes muy rápidas (hoy unas 97 por segundo para usar 60), con cuidado de no volver a perder cuadros con fuentes de 60 a 90 fps (ADR-036).
3. Medir lo mismo con OBS en igualdad de condiciones para saber qué parte del coste es propia de capturar y codificar en esta GPU.
