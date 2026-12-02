# ADR-054: grabar en una GPU elegida, y por qué no se prueba la otra en caliente

- **Fecha:** 2026-12-01
- **Estado:** Implementado y medido en una laptop híbrida Intel + NVIDIA, con juegos reales. Sin probar en AMD, en escritorio ni con otra conexión de pantallas.
- **Relación:** corrige la suposición de [ADR-053](053-recording-on-the-gpu-that-draws.md) (que la GPU predeterminada del proceso es la integrada); sale de lo medido en ADR-045 y ADR-053.

## El problema

Al mover la pantalla externa a un puerto que maneja la NVIDIA, la GPU **predeterminada de un proceso nuevo** pasó a ser la NVIDIA (la que maneja la pantalla principal). Con eso el supervisor de ADR-053 no se activa y la app grababa siempre ahí. Había que poder grabar en una GPU elegida sin depender de cuál da Windows al proceso, y saber cuál conviene.

## Lo que dicen otros proyectos

Solo se estudió; no se copió código.

- **OBS** corre en una sola GPU y captura pantallas de otra con Windows Graphics Capture, que «puede capturar el escritorio entre adaptadores». Elige ese método si el monitor no aparece entre las salidas de su GPU ([PR 4140](https://github.com/obsproject/obs-studio/pull/4140)). No documenta el costo de cruzar adaptadores.
- **Sunshine** no asume nada de la conexión: **prueba** cada salida con una captura real, y la GPU de un proceso se fija al crear su primer objeto DXGI ([PR 782](https://github.com/LizardByte/Sunshine/pull/782), [PR 801](https://github.com/LizardByte/Sunshine/pull/801)).
- **Microsoft** no dice en qué adaptador viven el dispositivo y los cuadros de la captura, ni su costo cuando no coinciden.
- Un caso de captura en híbridos concluye que mover cuadros completos entre adaptadores es lo lento, y que conviene mover menos datos.

Nadie mide este caso con un juego real, así que decidió la medición propia.

## Lo que se construyó

- **Grabar en una GPU concreta dentro del proceso**: el dispositivo de la captura se crea en el adaptador elegido y el codificador lo sigue. Sin proceso nuevo; el cambio tarda 1–3 s y vacía la memoria. Con Intel como destino dentro de un proceso que arranca en la NVIDIA, funcionan la captura entre adaptadores y el codificador Quick Sync.
- **Qué GPU maneja cada pantalla**, de la configuración de pantallas de Windows (`QueryDisplayConfig`). DXGI no lo dice en un híbrido. Se comprobó contra `nvidia-smi`.
- **La regla**: un programa se graba donde dibuja; una pantalla, donde dibuja el programa que más usa la GPU de alto rendimiento, y si no hay ninguno, donde está conectada. Sube en 6 s y baja tras 2 minutos sin uso (ADR-053).
- **`--diagnose-gpus`**: cómo están conectadas las GPU y las pantallas, y en cada GPU una prueba de captura y de codificador de hardware. El registro del motor guarda lo mismo al arrancar, y va en el diagnóstico exportado.
- **`--capture-adapter default|power-saving|high-performance`**, solo para medir.

## Lo medido

Laptop con la pantalla de 2560×1440 a 180 Hz manejada por la NVIDIA, Roblox real, tres rondas alternando el orden, FPS con PresentMon:

| Qué se grababa | FPS del juego | 1 % bajo |
|---|---|---|
| Nada | 171,7 | 87,1 |
| Ventana, en la NVIDIA | 169,4 (−1 %) | 83,8 |
| Pantalla, en la NVIDIA | 172,5 (0 %) | 90,7 |
| Ventana, en la Intel | 108,0 (**−37 %**) | 61,8 |
| Pantalla, en la Intel | 91,0 (**−47 %**) | 48,8 |

La grabación salió a 60 imágenes por segundo, sin turnos saltados, en las dos. Con una carga sintética que mantenía la NVIDIA al 88 % (126 FPS) la diferencia fue menor, pero en el mismo sentido: grabar en la NVIDIA costó entre −4 y −9 %, y en la Intel entre −9 y −11 %. Con la pantalla en la Intel y un juego en la NVIDIA (ADR-053), grabar en la NVIDIA también ganó.

**Lo que cuesta la otra GPU crece con los cuadros que el juego presenta**: cada uno se copia entre adaptadores.

Con Overwatch al máximo (NVIDIA al 78–94 % y a 87 °C con freno por software) la grabación en la NVIDIA salió entrecortada: 33–44 imágenes nuevas por segundo de 60, 12–21 turnos saltados. No se midió con la Intel; con lo anterior, costaría muchos FPS al juego.

## Decisión

1. **Se graba donde el juego dibuja, o donde está la pantalla.** No se mueve la grabación a la otra GPU porque va mal.
2. **Se quitó una primera versión que probaba la otra GPU por un rato y se quedaba con la mejor** (commit `b210d16`). Lo que la prueba le cuesta al juego (hasta la mitad de sus FPS) no se puede medir mientras se juega, y el contador del juego no lo ve.
3. **En su lugar, un aviso**: si la grabación se salta más de 3 turnos por segundo durante 20 s, la app lo dice en lenguaje llano y sugiere la calidad «Ligera» (30 FPS), bajar los gráficos o limitar los FPS del juego. No se baja nada solo: lo que se cede es de la persona.
4. **La persona puede elegir la GPU** (Ajustes → Video), y ahora la opción aparece también cuando el proceso arranca en la dedicada.

## Límites y pendiente

- Sin probar en AMD, en un escritorio con dos GPU ni con las pantallas en la integrada tras este cambio.
- La medición de codificadores se guarda por la GPU predeterminada del proceso: grabando en la otra, la lista de Ajustes describe la primera.
- Si limitar los FPS del juego arregla la grabación entrecortada con Overwatch, no se ha comprobado.
- PresentMon dejó de grabar a los dos minutos en una corrida con tres sesiones a la vez; con una sola funcionó todas las veces.
