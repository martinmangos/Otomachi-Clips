# ADR-055 — Propiedad del replay y publicación de clips

**Fecha** 2026-12-03. **Estado** Implementado. Cualificación de larga duración pendiente.

## Contexto y problema

El guardado recorría los paquetes prestados mientras retenía el bloqueo de `EngineService`. La latencia de escrituras, `sync_all` o el bloqueo de SQLite podía impedir entregar paquetes y responder por IPC. El arranque también borraba archivos `*.part` sin verificar su propietario. Una prueba aislada reprodujo ambos problemas.

## Decisión e invariantes

- El replay comprimido sigue en RAM. Hay video actual, audio y como máximo una generación retirada. La duración, las plazas y el tamaño individual de paquete limitan esos anillos.
- Una sola exportación en curso comparte referencias a los paquetes seleccionados. Los solicitantes en espera carecen de snapshot. El alta en SQLite, el mux y las escrituras operan fuera del bloqueo de captura. El cierre explícito espera guardados en curso.
- El guardado selecciona paquetes de una descripción compatible, empieza en un cuadro clave y conserva el corte de audio por PTS. `.clip`, MP4 y esquema SQLite conservan su formato.
- Cada publicación posee un archivo temporal exclusivo en el volumen de destino. Se vacía y sincroniza el contenido antes de publicar con `persist_noclobber`. El guardado retira sus propias salidas si falla el registro. El arranque respeta archivos de otros procesos. Un cierre abrupto puede dejar un archivo temporal ignorado o un archivo completo todavía sin fila.
- El tamaño útil se mide por longitud del payload. La capacidad reportada incluye payload reservado, ranuras, estructura de paquete y contadores de referencias estimados. Se resta el solapamiento con los anillos al estimar cuánto añade una exportación en curso.

## Alternativas y consecuencias

Se descartaron volcar el replay a disco, duplicar paquetes y recortar duración o calidad al superar un tope arbitrario. Una referencia compartida puede conservar un paquete después de su evicción. El coste de esa memoria queda limitado a un snapshot exportable. El productor todavía depende de que Windows pueda asignar memoria para los paquetes nuevos; la detección de presión no cambia el replay.

## Aceptación y verificación

Una colisión entre dos guardados debe conservar el primer archivo. Un bloqueo SQLite debe permitir que el motor conteste el estado y siga recibiendo paquetes. La reproducción y decodificación deben seguir pasando en las rutas disponibles. Véanse `tools/compare/export_contention.py`, las pruebas de replay y las de integración de AV. [NamedTempFile](https://docs.rs/tempfile/latest/tempfile/struct.NamedTempFile.html) · [VecDeque](https://doc.rust-lang.org/std/collections/struct.VecDeque.html) · [FFprobe](https://ffmpeg.org/ffprobe.html)
