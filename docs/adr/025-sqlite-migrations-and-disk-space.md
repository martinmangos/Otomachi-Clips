# ADR-025: Migraciones de SQLite y aviso de disco lleno

## Contexto
`clips.db` se creaba con un `CREATE TABLE IF NOT EXISTS` sin versión: cualquier
columna nueva habría exigido tocar a mano las bases ya existentes, y no había
forma de detectar una base escrita por una versión posterior. Por otro lado
(SPEC-GAP §18) el motor solo se enteraba de un disco lleno cuando `WriteFile`
fallaba con el error 112/39, y lo mostraba como un error genérico de fichero
después de haber dejado el `.clip` a medias.

## Decisión
- **Versión de esquema.** `PRAGMA user_version` guarda `SCHEMA_VERSION` (1).
  `migrate()` corre en una transacción: con `user_version = 0` crea la tabla y
  el índice `clips_created_at`; si la versión es mayor que la soportada,
  `StorageManager::new` falla con un mensaje que pide actualizar OtomachiClips. Una
  base anterior (v0 con la tabla) migra sin perder filas.
- **Una sola forma de abrir.** Todas las consultas pasan por `open_db()`, que
  añade `busy_timeout` de 5 s: el motor y el dashboard usan conexiones
  separadas sobre el mismo fichero y un guardado puede coincidir con un
  refresco de la biblioteca.
- **Espacio libre.** `otomachi_storage::free_space_bytes(dir)` usa
  `GetDiskFreeSpaceExW` (bytes disponibles para el usuario) y devuelve `None`
  cuando no se puede saber. Antes de escribir, `ensure_clip_space()` compara el
  espacio con `required_clip_bytes()`: datos de los paquetes × copias
  (`.clip` + `.mp4` en el pipeline real, una sola en simulado) + 16 MiB de
  margen para el contenedor y la pista AAC.
- **Errores de escritura.** `storage_err()` traduce 112 (`ERROR_DISK_FULL`) y 39
  (`ERROR_HANDLE_DISK_FULL`) a "disk full while writing the clip".

## Consecuencias
- Una base de una versión futura no se abre en vez de escribirse con un esquema
  que no se conoce; el usuario ve el motivo en el error.
- El chequeo previo es una estimación: el margen cubre el audio (como mucho
  ~12 MiB en un replay de 10 min) y el contenedor MP4. Si otro proceso llena el
  disco entre la comprobación y la escritura, el fallo sigue saliendo por
  `storage_err` con el mensaje de disco lleno.
- Si la consulta de espacio falla (unidad de red, plataforma sin
  implementación) el guardado continúa: un dato desconocido nunca bloquea.
- El índice acelera `list_clips` (`ORDER BY created_at DESC`).
- `busy_timeout` no elimina `SQLITE_BUSY`, solo lo hace improbable.

## Publicación segura del clip (2026-11-26)
- Antes de escribir se estima el tamaño (bytes de paquetes por copia + 200 MiB
  de suelo) y, si `free_space_bytes` da menos, falla con
  `No hay espacio en disco: faltan X MB en <carpeta>` (`last_save_error`: lo
  muestran el toast del dashboard y el aviso del hotkey). No se escribe nada.
- `.clip` y `.mp4` se escriben como `*.part`, se hace `sync_all` y se renombran.
  La fila de BD solo se inserta tras los dos renombrados; ante cualquier error
  se borran `.part` y archivos ya publicados.

## Límites
- Sin límite de espacio configurable ni borrado automático de clips antiguos.
- Desde [ADR-055](055-replay-ownership-and-safe-export.md), al arrancar se
  respeta cualquier temporal ajeno. No hay reconciliación automática tras un cierre abrupto.
- `free_space_bytes` no está implementado fuera de Windows (`None`).
