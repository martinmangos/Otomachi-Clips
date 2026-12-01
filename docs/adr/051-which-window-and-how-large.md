# ADR-051: qué ventana de un programa se graba y a qué tamaño máximo

- **Fecha:** 2026-11-30
- **Estado:** Corregido. Reproducido y comprobado con una ventana de prueba en una laptop (Intel UHD).
- **Relación:** corrige la elección de ventana de las fuentes `process:<exe>` ([ADR-034](034-visual-source-picker-and-plain-language.md)) y completa el tamaño de salida de la ruta de [ADR-031](031-hardware-encoding-by-adapter.md).

## El fallo

En uso real, elegir **Windows Explorer** dejó la app sin grabar, reintentando cada 2–3 s (más de 50 intentos) con «no usable hardware H.264 encoder». El mensaje solo citaba el último intento (NVIDIA, que desde la Intel nunca se activa). Eran dos errores:

1. **La captura elegía el escritorio.** Para un programa tomaba su ventana más grande, y el escritorio de Windows es de `explorer.exe` y abarca todas las pantallas: 4480×1440 con dos. El selector sí lo descartaba (no sale en Alt+Tab) y mostraba el título de la carpeta: se veía una cosa y se grababa otra.
2. **No había tamaño máximo.** Con tamaño «original», esos 4480 de ancho llegaban al codificador, y Quick Sync H.264 rechazó el formato (`SetOutputType`, `0xC00D36B4`). Lo mismo ocurriría con cualquier pantalla o ventana de más de 4096 de ancho, como un monitor de 5120×1440.

Una ventana de prueba de 4480×1440 reprodujo los cuatro rechazos y el mismo error.

## Decisión

- **Ventana de un programa:** nunca la del escritorio (`GetShellWindow`). Entre las demás, las que ofrece el selector (Alt+Tab y no ocultas por Windows) van antes que cualquier otra, por grande que sea; después, la mayor. Si el programa no tiene ninguna de las primeras, se sigue capturando la mayor de las otras, como antes. Sin ninguna, se espera a que abra una.
- **Tamaño codificado:** después del tamaño elegido, se limita el lado mayor a **4096 en H.264** y **8192 en HEVC y AV1**, reduciendo con la misma proporción (`Codec::max_side`). Es un límite del formato, no una regla por tarjeta.

## Alternativas

- **Probar el tamaño completo y reducir solo si falla:** respetaría un codificador que admitiera más, a cambio de recorrer toda la escalera en cada arranque. No se conoce en este equipo ninguno de H.264 que pase de 4096.
- **Ocultar el Explorador del selector:** esconde el síntoma; las ventanas de carpeta se pueden grabar.

## Comprobado

- La ventana de 4480×1440 se graba a 4096×1316 con Quick Sync: 1 minuto, 3 clips válidos, 0 parones, 1 cuadro de 2.625 sin grabar.
- Con las ventanas reales del Explorador abiertas, ahora se elige la de la carpeta (1139×641) y no el escritorio. Solo se consultó su tamaño; no se capturó.
- Pruebas: la ventana ofrecida gana a una mayor que no lo es, el escritorio no puede ser la de un programa y los tamaños que superan el límite se reducen.

**No comprobado:** un monitor de más de 4096, HEVC o AV1 por encima de 4096, y otras GPU.

## Pendiente

- El mensaje de error que ve la persona está en inglés y con términos técnicos.
- Ante un fallo que no se va a arreglar solo, la recuperación reintenta sin fin cada 2–3 s: en este caso escribió unos 250 KB de registro en 6 minutos, lo que en unas horas expulsaría los registros anteriores de [ADR-050](050-diagnostic-report.md).
