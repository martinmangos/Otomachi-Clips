# ADR-053: grabar en la GPU que dibuja lo que se graba

- **Fecha:** 2026-11-30
- **Estado:** Implementado y probado con adaptadores reales en una laptop híbrida Intel + NVIDIA. **Falta repetir la medición con un juego usando esta versión**, y probar en AMD y en otros equipos.
- **Corregido por:** [ADR-054](054-recording-on-a-chosen-gpu.md): con la pantalla en la dedicada, el proceso arranca en ella y puede grabar en la otra sin supervisor.
- **Relación:** cambia lo que [ADR-031](031-hardware-encoding-by-adapter.md) dejó (grabar siempre en el adaptador predeterminado); completa [ADR-045](045-recording-on-another-gpu.md), que solo midió el juego en la integrada.

## El problema

En uso real, abrir la app mientras se jugaba frenaba el equipo. Con Roblox dibujado por la NVIDIA y las dos pantallas conectadas a la Intel (lo confirma la configuración de pantallas de Windows), grabar en la Intel la llevaba casi al límite, en su mayor parte por el compositor de Windows.

## Lo medido

Una corrida de 40 s por parte, un juego, esta laptop. Pantalla de 2560×1440 a 180 Hz.

| Qué se grababa | FPS del juego | 1 % bajo | Intel 3D |
|---|---|---|---|
| Nada (dos veces) | 160,6 y 163,5 | 79 y 70 | 4–6 % |
| Pantalla, en la Intel | 77,2 | 40 | 88 % |
| Pantalla, en la NVIDIA | 95,9 | 44 | 29 % |
| Ventana, en la Intel | 112,4 | 47 | 69 % |
| Ventana, en la NVIDIA | 113,3 | 49 | 29 % |

El grabador codificó unos 60 FPS en las cuatro. En las dos partes de pantalla el juego estuvo al frente todo el tiempo medido; en ventana con la Intel, solo el 67 %. Una corrida anterior, sin FPS, dio la misma diferencia de carga (72 % contra 26 % en ventana).

- En pantalla, grabar en la NVIDIA dio 19 FPS más y descargó la Intel. En ventana los FPS no cambiaron y la Intel quedó libre.
- **Grabar sigue costando un 30–40 % de los FPS también en la NVIDIA.** Con la Intel ya sin saturar, la causa es otra y no está establecida. Sin probar: la prioridad de GPU alta que pide el motor, y el procesador, que ya está en 95 °C al jugar sin grabar.

## Fuentes que no coinciden

OBS recomienda la GPU de alto rendimiento para capturar un juego o una ventana, y pide a los drivers esa GPU con dos símbolos exportados. DKRecorder y ClipBack, proyectos pequeños, graban en la GPU que maneja la pantalla, y DKRecorder midió (una laptop, carga sintética) que capturar en la dedicada costaba más FPS. Ninguna fuente mide este caso con un juego real, así que decidió la medición propia. No se copió código de ninguno.

## Decisión

**Dos compilaciones del mismo motor.** Un MFT de NVIDIA solo se activa si el proceso corre en esa GPU (ADR-031), y la GPU de un proceso se decide al arrancar. `otomachi-engine-gpu.exe` exporta `NvOptimusEnablement` y `AmdPowerXpressRequestHighPerformance`; `otomachi-engine.exe`, no. No se toca la configuración de gráficos de Windows.

**Un supervisor, solo si hay elección.** Si Windows da un adaptador distinto para «ahorro» y para «alto rendimiento», el proceso no está ya en el segundo y el otro ejecutable está al lado, `otomachi-engine.exe` pasa a supervisor: ejecuta un motor cada vez, en un *job object* que lo cierra si el supervisor termina, y un mutex evita dos supervisores en el mismo canal. No captura ni escucha. En cualquier otro PC el motor corre como antes. `--no-gpu-switching` lo desactiva (bancos de pruebas).

**El motor que graba decide** y lo dice con su código de salida (80: a alto rendimiento; 81: volver; 82: no puede grabar). Cada 2 s lee los contadores de GPU por proceso de Windows (los del Administrador de tareas): sin permisos especiales, sin tocar el juego.

- **Un programa:** se suman los procesos con su ejecutable. Sube si usa ≥5 % del 3D de la GPU de alto rendimiento y más que de la otra; estando allí le basta un 1 %.
- **Una pantalla:** el programa que más usa el 3D de la GPU de alto rendimiento, sin contar `dwm.exe`, `csrss.exe` ni a OtomachiClips (el compositor trabaja allí también para la grabación). Sube con ≥10 %; se queda con ≥3 %.

No hay listas de juegos ni de tarjetas.

**Cambiar borra la memoria**, porque es otro proceso. Por eso:

- **Subir** pide 6 s seguidos de uso. Se pierde lo anterior al juego.
- **Bajar** pide 2 minutos sin uso, o la duración de la memoria más 30 s si es mayor: lo último del juego se puede guardar después de cerrarlo.
- Tras elegir otra fuente la memoria ya está vacía, y se puede bajar en 6 s.
- Un programa abierto y quieto (menú, minimizado) no mueve nada.
- Más de 6 cambios en 10 minutos detienen los cambios.

**Si la de alto rendimiento falla** (el driver no la concede, no hay video en 30 s o su proceso se cierra), vuelve el motor normal y no se reintenta hasta que arranque otro supervisor. La app lo avisa.

**La persona manda:** Ajustes → Video → «Tarjeta gráfica para grabar»: automática, ahorro de energía o alto rendimiento. Solo aparece en equipos con elección. La decisión y su motivo quedan en el registro, que va en el diagnóstico exportado.

**La app** espera tres consultas sin respuesta antes de mostrar «Sin conexión» en estos equipos, y recarga la lista de codificadores al cambiar de GPU. Cada compilación guarda su propia medición de codificadores (`encoder-capabilities.json` y `encoder-capabilities-gpu.json`).

## Comprobado

En la laptop híbrida, con el banco de carga dibujando en la NVIDIA como si fuera un juego, canal y ajustes propios, sin sonido y sin guardar clips:

- Sube unos 12 s después de arrancar la carga (incluye 4 s de calibración), con cerca de 1 s sin grabar.
- Obedece «ahorro de energía» y vuelve a «automática».
- Sigue arriba 100 s después de cerrar la carga y baja a los 124 s.
- Al matar a la fuerza el motor de la NVIDIA, el otro graba en 1,4 s y no reintenta.
- El apagado por el canal deja cero procesos; matar al supervisor cierra a su motor.
- Desde la app publicada, elegir «alto rendimiento» cambia la tarjeta mostrada en 2 s sin mostrar «Sin conexión».

Pruebas automáticas: criterio, lectura de contadores y supervisor en Rust; espera de la app, textos y aviso en C#.

## Cuando la pantalla principal va a la GPU dedicada (2026-12-01)

Se movió el cable de la pantalla externa al USB-C que ASUS anuncia con G-SYNC, y esa pantalla (la principal) pasó a manejarla la NVIDIA. Se comprobó con la configuración de pantallas de Windows y con `nvidia-smi`. Los hechos:

- **La GPU predeterminada de un proceso nuevo es la que maneja la pantalla principal.** Con la pantalla en la NVIDIA, DXGI la lista primero y `otomachi-engine.exe` graba en ella. Una copia del motor instalado, arrancada aparte, lo mostró: grabó en la NVIDIA y sin supervisor.
- **El supervisor no se activa** (`supervisor::available()` ve que el proceso ya está en la GPU de alto rendimiento) y la opción de Ajustes no aparece, porque no hay nada entre lo que elegir. La app graba siempre en la NVIDIA. La regla de esta decisión supone que la predeterminada es la integrada.
- Una corrida de tres rondas con Overwatch (2560×1440, partida real, NVIDIA al 78–94 % y a 87 °C con freno por software) **no comparó Intel contra NVIDIA**: todos los grabadores acabaron en la NVIDIA. Lo medido ahí es grabar en la NVIDIA con el juego saturándola: 33–44 imágenes nuevas por segundo de 60, 12–21 turnos saltados por segundo, `p99` de codificación de 35 a 85 ms, NVENC al 9–15 %. En ventana o en pantalla no hubo diferencia. PresentMon se detuvo a los dos minutos (probablemente por varias sesiones a la vez), así que no hay FPS del juego fiables.
- Una medición parcial anterior (35 imágenes por segundo «desde la Intel») también era de la NVIDIA y no vale.
- Con la pantalla en la Intel, lo medido en esta decisión sigue valiendo.

**Decisión de la persona:** dejarlo así por ahora.

**Falta:** elegir un adaptador de forma explícita (grabar en la Intel aunque la pantalla esté en la NVIDIA) y repetir la comparación con una sola sesión de PresentMon.

## Pendiente y límites

- **Medir FPS con un juego usando la versión final**, y de paso con `OTOMACHI_NO_GPU_PRIORITY=1`.
- Sin probar en AMD, en un PC de escritorio con dos GPU ni con pantallas conectadas a la dedicada.
- Con una pantalla elegida, cualquier programa que dibuje fuerte en la dedicada la sube, aunque no esté en esa pantalla.
- La primera vez en la GPU de alto rendimiento se miden sus codificadores en segundo plano, quizá con el juego recién abierto.
- La memoria empieza de cero en cada cambio.
