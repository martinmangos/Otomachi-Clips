# ADR-028: Subida de clips a un Media Host propio

Estado: aceptado e implementado.

## Contexto
El usuario quiere compartir un clip con un enlace de incrustación sin salir de la app. Tiene un Media Host propio con API HTTP (clave de API, subida multipart, `GET /api/v1/me`).

## Decisión
- Todo en el escritorio (`MediaHostClient` en `OtomachiClips.Core/Upload`); el motor, el IPC y `clips.db` no cambian.
- Ajustes en `ui-prefs.txt`: `upload_host` (vacío por defecto, sin dominio fijo en el código), `upload_api_key` (solo en ese fichero local; la pantalla nunca la muestra y no se escribe en el log) y `upload_auto` (false).
- Subida: `POST {host}/api/v1/upload` (sin seguir redirecciones, para no reenviar la clave), cabecera `X-API-Key`, multipart con el `.mp4` en streaming desde disco (`file`), tiempo máximo de 1 h. Una subida a la vez (cola con mutex). Los errores de la API (`{"error": ...}`, 413, cuota, 429) se muestran con su texto.
- Enlace: como `linkBaseFor` del panel: `https://<subdominio>.<dominio>` si `/api/v1/me` trae subdominio, si no el host; más la ruta `url` de la respuesta. `/me` se pide una vez por host/clave y se cachea.
- Resultado en `<nombre>.upload.json` junto al clip (`url`, `id`, `deleteToken`, `host`, `uploadedAt`). Se borra al borrar el clip; el fichero remoto se conserva.
- Disparadores: `upload_auto` tras el guardado que detecta el sondeo del estado (el mismo del aviso y la voz), y los botones «Subir» / «Copiar enlace».
- Aviso: estado `busy` ("Subiendo…", barra indeterminada y porcentaje, sin temporizador de cierre) y después "Enlace copiado" o "No se pudo subir" con el motivo.

## Consecuencias
- La clave queda en texto plano en `%APPDATA%\OtomachiClips\ui-prefs.txt` (permisos del perfil del usuario).
- El token de borrado queda en el `.upload.json`; no hay "borrar remoto" desde la app.
