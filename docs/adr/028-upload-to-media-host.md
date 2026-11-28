# ADR-028: Subida de clips a un Media Host propio

Estado: aceptado e implementado.

## Contexto
El usuario quiere compartir un clip con un enlace de incrustación sin salir de la app. Tiene un Media Host propio con API HTTP (clave de API, subida multipart, `GET /api/v1/me`).

## Decisión
- Todo en el escritorio (`apps/otomachi-desktop/src/upload.rs`); el motor, el IPC y `clips.db` no cambian.
- Ajustes en `ui-prefs.txt` (parseo retrocompatible): `upload_host` (vacío por defecto, sin dominio fijo en el código), `upload_api_key` (solo en ese fichero local; no se serializa hacia la UI, que solo sabe si hay una guardada; `Debug` no la imprime) y `upload_auto` (false).
- Subida: `POST {host}/api/v1/upload`, cabecera `X-API-Key`, multipart con el `.mp4` en streaming desde disco (`file`), tiempo máximo de 1 h. Una subida a la vez (cola con mutex). Los errores de la API (`{"error": ...}`, 413, cuota, 429) se muestran con su texto.
- Enlace: como `linkBaseFor` del panel: `https://<subdominio>.<dominio>` si `/api/v1/me` trae subdominio, si no el host; más la ruta `url` de la respuesta. `/me` se pide una vez por host/clave y se cachea.
- Clips > 90 MiB (`SingleRequestMax`; el proxy corta peticiones > 100 MB): sesión reanudable `POST /api/v1/uploads` → `PATCH` con `Upload-Offset` y `chunkSize` del servidor → `POST .../complete`. Un 409 resincroniza desde el offset real, un fallo de red/5xx consulta `GET` antes de reintentar (1 s y 3 s, 3 intentos), un 404 reinicia desde 0 una sola vez y cancelación/agotamiento hace `DELETE` best-effort. El progreso sigue siendo del archivo completo y el sidecar no cambia (`ChunkedUploadTests`).
- Si la sesión trae `parallel`: cola de offsets con `min(parallel, trozos)` workers sobre HTTP/1.1 (`MaxConnectionsPerServer` sin tope, conexiones TCP distintas), `FileRangeContent` en streaming con buffer de 256 KiB por worker desde `ArrayPool`, 409 «chunk in progress» espera 500 ms, `GET.missing` evita reenviar trozos ya recibidos y el porcentaje agregado con `Interlocked` es monótono (100 % solo tras `complete`; `ParallelChunkUploadTests`). Sin `parallel` se mantiene el camino secuencial anterior.
- Resultado en `<nombre>.upload.json` junto al clip (`url`, `id`, `deleteToken`, `host`, `uploadedAt`). Se borra al borrar el clip; el fichero remoto se conserva.
- Disparadores: `upload_auto` tras el guardado detectado por el sondeo de la bandeja (el mismo del aviso y la voz), y botón "Subir"/"Copiar enlace" por fila. El enlace se copia con `clip.exe` (sin plugin ni `unsafe`).
- Aviso: estado `busy` ("Subiendo…", barra indeterminada y porcentaje, sin temporizador de cierre) y después "Enlace copiado" o "No se pudo subir" con el motivo.

## Consecuencias
- Nueva dependencia `reqwest` con `rustls` (sin OpenSSL; compila `aws-lc-sys`, tarda más la primera vez).
- La clave queda en texto plano en `%APPDATA%\OtomachiClips\ui-prefs.txt` (permisos del perfil del usuario).
- El token de borrado queda en el `.upload.json`; no hay "borrar remoto" desde la app.
