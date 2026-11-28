# ADR-033: qué puede codificar cada PC se detecta en ese PC

- **Fecha y corte de la investigación:** 2026-11-27
- **Estado:** Implementado. Medido en una laptop híbrida Intel + NVIDIA.
- **Alcance:** detección de códecs y rutas por equipo, aislamiento de fallos del driver, prioridad de GPU y lo que muestra el panel.
- **Relación:** amplía [ADR-031](031-hardware-encoding-by-adapter.md), que decide las rutas.

## Problema

Nadie puede probar cada tarjeta. Una lista de modelos envejece con cada GPU y cada driver, y un resultado en un equipo no dice nada de otro. La escalera de ADR-031 ya se adapta sola (usa la enumeración de Windows y una prueba de arranque), pero faltaba:

- El panel ofrecía los códecs **registrados**, no los que funcionan ni los que llegan a tiempo real. En una Intel UHD ofrecía AV1, que solo hace 33 FPS a 1080p.
- La prueba corría dentro del motor: un driver que se cierra al probar una ruta tumbaba la grabación.
- La espera antes de liberar un MFT estaba condicionada al fabricante (`VEN_10DE`).
- La captura no pedía prioridad en la GPU.

## Investigación: ¿existe una base de datos de códecs para evitar probar?

No hay una base de datos completa, legible por programas y válida para saber qué hará un PC concreto:

| Fuente | Qué ofrece | Por qué no basta |
|---|---|---|
| [Matriz de NVIDIA](https://developer.nvidia.com/video-encode-decode-support-matrix) | Tabla por GPU, incluidas las de portátil | Solo NVIDIA; no es una API; no habla de drivers ni de los MFT de Windows |
| [AMD (wiki de AMF)](https://github.com/GPUOpen-LibrariesAndSDKs/AMF/wiki/GPU%20and%20APU%20HW%20Features%20and%20Support) | Tabla por familia y versión de VCN | No es por modelo ni legible por programas |
| [Intel `media-driver`](https://github.com/intel/media-driver) | Tablas por plataforma | Del driver de **Linux** |
| [vulkan.gpuinfo.org](https://vulkan.gpuinfo.org/) | Informes enviados por usuarios, con extensiones Vulkan Video | Describe Vulkan, no Media Foundation; cobertura parcial |
| [Lista de fallos de drivers de Chromium](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/gpu/config/gpu_driver_bug_list.json) | Lo más parecido a unos "offsets": reglas por fabricante y versión de driver | Solo **desactiva** funciones con fallos conocidos de Chromium; no dice qué soporta una GPU |

Lo que hacen los proyectos grandes es **preguntar y probar en el equipo del usuario**:

- **OBS Studio** lanza procesos de prueba por fabricante (`obs-nvenc-test`, `obs-amf-test`, `obs-qsv-test`) que preguntan al driver con su SDK; si el proceso se cae, ese fabricante se descarta sin tumbar OBS. Su asistente de configuración codifica 5 s por resolución y acepta las que pierden 10 cuadros o menos. (Código estudiado en el commit `74c1c984`; es GPL-2.0 y no se copió nada.)
- **Chromium** enumera con `MFTEnum2` por adaptador, lee [`MF_VIDEO_MAX_MB_PER_SEC`](https://learn.microsoft.com/en-us/windows/win32/medfound/mf-video-max-mb-per-sec) del encoder y aplica su lista de fallos.
- **Sunshine** prueba sus encoders al arrancar y al iniciar cada transmisión.

### Consultas oficiales de Windows, medidas en la laptop de prueba

| Consulta | Intel UHD | NVIDIA RTX 4070 Laptop | Conclusión |
|---|---|---|---|
| [`D3D12_FEATURE_VIDEO_ENCODER_CODEC`](https://learn.microsoft.com/en-us/windows/win32/api/d3d12video/ns-d3d12video-d3d12_feature_data_video_encoder_codec) (build 22000+) | H.264 y HEVC sí, **AV1 no** | H.264, HEVC y AV1 sí | Acierta con el AV1 falso por hardware de Intel, pero no dice velocidad |
| `MF_VIDEO_MAX_MB_PER_SEC` | H.264 1 320 000; HEVC **sin el atributo**; AV1 310 080 (≈38 FPS a 1080p; medido 33) | 983 040 en los tres códecs, un valor fijo | Pista parcial; no puede decidir |

No hay una consulta de Windows que dé los FPS que un encoder sostiene.

## Decisión

### 1. La medición en el equipo decide

`probe_codec` recorre las rutas de hardware de ADR-031 en el adaptador de captura. Cada una pasa la prueba de arranque y se mide al menos 1 s a 1080p60 con cuadros sintéticos. La velocidad se guarda en **píxeles por segundo**, así que sirve para cualquier resolución y FPS sin volver a medir.

- Gana la primera ruta que sostiene 1080p60 con un 25 % de margen para el juego.
- Si ninguna llega, se queda la más alta que ninguna ruta inferior supere por más de un 15 % (las rutas altas gastan menos CPU y las mediciones varían).
- Con más de un 25 % de margen sobre 1080p60 el códec es `ready`; si no, `slow`; sin ruta, `unavailable`.

D3D12 y `MF_VIDEO_MAX_MB_PER_SEC` **no deciden nada**: aparecen en `--diagnose-encoders`, junto con la versión de cada driver, para entender informes de otros equipos. El software H.264 no se sondea: es una elección del usuario.

### 2. Un proceso aparte

El motor se lanza a sí mismo con `--probe-encoders`. El hijo escribe una línea JSON **antes** de llamar a cada ruta y al terminar cada códec. Si se cierra o calla 30 s, el motor excluye esa ruta, la recuerda y lanza otro hijo para lo que falta (como máximo 8). Si muere sin llegar a una ruta, da por perdido el siguiente códec, así que siempre avanza. La grabación en curso no se entera.

### 3. Caché

El resultado se guarda en `encoder-capabilities.json`, junto a la configuración. Solo vale si no cambian la versión de la app, el build de Windows, la lista de GPU con sus versiones de driver y la GPU de captura. Con caché válida, la primera captura ya usa la ruta medida y evita las que cerraron el hijo. Sin caché, la captura arranca con la escalera normal y el sondeo corre en segundo plano.

### 4. El panel

`GetEncoders` devuelve `status` (`untested`, `testing`, `ready`, `slow`, `unavailable`) y `fps_1080p`. Ajustes ofrece los códecs que funcionan, marca los lentos con sus FPS y muestra "comprobando…" mientras se mide.

### 5. Sin reglas por tarjeta

La espera de 25 ms entre el fin del stream y la liberación se aplica a **todo MFT de hardware**, no a una lista de fabricantes. Solo cuesta al soltar un encoder. La causa y las mediciones están en ADR-031 §9.

Si aparece un fallo que solo ocurre con un driver y no se puede resolver de forma general, la regla irá en datos (fabricante, rango de versiones, enlace a la evidencia), como la lista de Chromium, y no en condicionales repartidos por el código. Hoy no hay ninguna.

### 6. Prioridad en la GPU

El dispositivo de captura pide la clase de proceso **`HIGH`** (`D3DKMTSetProcessSchedulingPriorityClass`) y prioridad de hilo 7 (`IDXGIDevice::SetGPUThreadPriority`). Ambas se aceptan sin ser administrador (comprobado con HAGS activado en las dos GPU). No se usa `REALTIME`: [Sunshine documenta](https://github.com/LizardByte/Sunshine/blob/master/src/platform/windows/display_base.cpp) congelaciones del encoder y cierres del driver con `REALTIME` y HAGS en NVIDIA. OBS usa `HIGH` con HAGS y `REALTIME` sin él, y omite Intel (sin motivo publicado en las fuentes leídas); aquí se aplica `HIGH` a todas, sin excepciones.

**Beneficio no demostrado todavía.** Con una carga sintética de cómputo que saturaba la Intel, el motor sostuvo 60 FPS con y sin prioridad (8 corridas de 66 s alternadas; en una sin prioridad cayó a 59,5). La CPU del motor varió entre 13,0 y 18,4 % de un núcleo sin diferencia atribuible. En esta GPU la conversión y el encoder usan motores distintos al saturado. Falta medirlo con un juego real. `OTOMACHI_NO_GPU_PRIORITY=1` la desactiva para comparar.

## Mediciones del 2026-11-27 (laptop híbrida, captura en la Intel UHD)

- Sondeo completo en release: **8,5 s** sin carga y unos 14 s con la GPU saturada.
- H.264 y HEVC: ≈ 326–330 FPS a 1080p (`ready`). AV1: ≈ 33 FPS (`slow`); con la GPU cargada cae a 14 FPS mientras H.264 y HEVC bajan cerca de un 25 %, coherente con que ese AV1 corre en shaders.
- Fallo inyectado (`OTOMACHI_PROBE_CRASH=h264:texture`, solo en builds de depuración) con el motor completo: el hijo se cerró dos veces (`0xc0000409`), el motor siguió respondiendo, excluyó las dos rutas de texturas, midió H.264 por RAM y lo guardó en la caché.

## Límites

- Un sondeo hecho con un juego abierto mide menos. Es conservador. Borrar `encoder-capabilities.json` o actualizar el driver lo repite.
- Se mide a 1080p; la velocidad por píxel a otras resoluciones es una estimación. La prueba de arranque sigue comprobando el tamaño real al grabar, y el aviso de rendimiento sostenido (ADR-031 §7) cubre el resto.
- Un resultado nuevo se aplica a la siguiente captura que se inicie; no reinicia la que está en marcha.
- Sigue sin verificarse en AMD, Intel Arc, Core Ultra ni escritorio NVIDIA. La detección no depende de la marca, pero eso es diseño, no una prueba en ese hardware. El informe de `--diagnose-encoders` de cada probador es la evidencia.

## Alternativas

- **Tabla de modelos en la app:** envejece y no cubre drivers ni portátiles.
- **SDK de cada fabricante (como OBS):** da más detalle, pero son tres integraciones para algo que Media Foundation más una medición ya responden.
- **Solo D3D12:** requiere build 22000, AV1 requiere Windows 11 24H2 y no informa velocidad.
