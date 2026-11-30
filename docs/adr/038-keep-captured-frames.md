# ADR-038: retener los cuadros capturados en lugar de copiarlos

- **Fecha:** 2026-11-28
- **Estado:** Implementado. Probado en una laptop; queda un pendiente anotado.
- **Relación:** sustituye la copia GPU→GPU de [ADR-026](026-capture-pacing-and-gpu-path.md) (paso 5); responde al primer punto pendiente de [ADR-037](037-game-like-loads.md).

## Contexto

En la ruta GPU, cada cuadro aceptado se copiaba entero a una textura propia (`CopyResource`), y desde ella el procesador de video lo convertía a NV12. ADR-037 midió que, con la Intel al límite, grabar quita un 10–20 % de fps y que la app usaba unos 4 puntos del motor 3D además de la conversión.

## Decisión

La captura conserva abierto el propio `Direct3D11CaptureFrame`: Windows no reutiliza su textura hasta que se cierra, y el convertidor la lee directamente. Se retienen hasta tres (el último, el anterior para rellenar huecos y el cambio pequeño pendiente de ADR-036), así que la reserva de Windows pasa de 4 a **6** y siempre le quedan tres libres. La memoria no cambia: antes eran 4 de la reserva y 2 copias propias. La ruta por CPU sigue copiando y devolviendo el cuadro al momento.

## Resultados

Anterior = `86750b2`. Todos los clips se decodificaron; ninguno tuvo cuadros ilegibles ni desordenados (la marca de cada cuadro lo habría mostrado si Windows reescribiera un cuadro retenido).

**Coste, carga constante sin límite a 1080p** (`cost.toml`, 5 parejas; diferencias nueva − anterior con IC 95 %):

| | Anterior | Nueva | Diferencia |
|---|---|---|---|
| fps perdidos frente a sin la app | 17,1 % | **13,5 %** (en las 5 parejas, 13,3–14,0) | |
| fps (sin la app: 153,9) | 127,6 | 133,1 | +5,4 [+4,7, +6,1] |
| 1 % low (fps) | 75,1 | 84,5 | +9,5 [+6,0, +14,0] |
| p99 del tiempo de cuadro (ms) | 12,0 | 11,1 | −1,0 [−1,2, −0,7] |
| 3D de la app (puntos) | 4,1 | 0,0 | |
| Conversión de color (puntos) | 6,2 | 6,1 | sin cambio |
| 3D de otros (puntos) | 6,3 | 6,5 | sin cambio apreciable |

**GPU saturada, 5 parejas:** fps de la carga +4,2 % y 1 % low +10,8 %. Codificar un cuadro pasa de ≈5,3 ms de media (p99 de 38–56 ms) a ≈1,8 ms (p99 de 6–10 ms), y las codificaciones lentas de 22–42 por prueba a 0. La copia hacía esperar al hilo del pipeline.

**Cursor en movimiento sobre la pantalla** (3 parejas): sin repetidos; 3D total de la Intel entre 4 y 7 puntos menos.

**Cadencias** (30 a 180 fps y sin límite, una prueba cada una): ningún repetido evitable.

**Cambios de tamaño de la ventana grabada** (7 cambios, script en los resultados): mismo comportamiento que la versión anterior; el clip se decodifica sin errores y un cuadro revisado a ojo se ve completo.

`cargo test --workspace`: 412 pasan, 4 ignorados.

## Pendiente: cuadros que faltaron en una tanda

*Seguimiento en [ADR-047](047-late-frames.md): los 165 Hz se lograron provocar y no eran la causa; se encontró otra forma de perder cuadros con la misma huella.*

En la primera tanda saturada, en 3 de 5 parejas la versión nueva dejó fuera hasta 15 cuadros de la carga por clip (0,6 % en total; la anterior 0,05 %). El clip repetía **el cuadro anterior**: esos cuadros no llegaron a codificarse, no se corrompieron. Aun así, en esa tanda la nueva repitió menos en total (12,9 % frente a 15,6 %) porque la carga iba más rápida.

Esa tanda se midió con la composición de Windows a 165 Hz (ADR-036). Repetida a 180 Hz, no faltó ningún cuadro en 10 clips, tampoco con una reserva de 8. No se logró provocar los 165 Hz (animación en la pantalla integrada, ventana Direct3D allí o el cursor allí), así que la causa sigue sin confirmar. Si reaparece: comparar reservas de 6 y 8 en esa misma situación.

## Consecuencias

- La ruta GPU depende de que el procesador de video admita las texturas de Windows como entrada. En la Intel funciona. Si otro equipo no lo admite, el motor ya cae a la ruta por CPU con un aviso en el log ("GPU encode failed"). **No probado en AMD ni en NVIDIA.**
- Sigue pendiente el resto del coste (≈13 %): sobre todo la conversión de color y el trabajo de Windows al capturar.
