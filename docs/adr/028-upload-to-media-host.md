# ADR-028: Subida de clips a Otomachi

Estado: aceptado e implementado.

## Contexto

La app comparte clips con un enlace de Otomachi. El backend permite subir archivos en trozos
en paralelo y reanudar una sesión si falla una petición (backend `09634b8`).

## Decisión

- La app usa `MediaHostBaseUrl`, un origen HTTPS configurado en `OtomachiClips.Core.csproj` que la
  compilación guarda en el ensamblado. Se puede cambiar con la propiedad MSBuild del mismo nombre.
  Ajustes → Compartir solo pide la clave de acceso. Se guarda localmente como `upload_api_key`.
- El usuario inicia la subida desde la biblioteca o el reproductor. Cada petición lleva `X-API-Key`
  y el cliente bloquea redirecciones. Se procesa un clip por vez, con un límite de una hora por clip.
- `POST /api/v1/uploads` recibe el nombre y el tamaño. El cliente usa `chunkSize` y `parallel` de la
  respuesta para organizar los `PATCH`; si falta `parallel`, envía un trozo por vez. Las peticiones
  concurrentes usan conexiones HTTP/1.1 separadas. Cada trozo se lee por posición desde el archivo,
  con un búfer acotado y la longitud exacta, incluido el último trozo.
- Un conflicto `chunk in progress` espera 500 ms. Un fallo de red o un 5xx permite hasta dos
  reintentos después de 1 y 3 s. Antes del reenvío se consulta `GET /api/v1/uploads/{id}` y se usa
  `missing` para omitir el trozo si ya llegó. Un 400 aborta la subida y un 404 de la sesión permite
  empezarla de nuevo una vez. La app intenta borrar la sesión con `DELETE` al cancelar o abortar.
- El progreso suma bytes de todos los trozos, conserva el máximo de cada trozo durante sus
  reintentos y llega al 100 % cuando `POST /api/v1/uploads/{id}/complete` confirma el resultado.
- El enlace usa el subdominio y dominio de `GET /api/v1/me` cuando están configurados. En los
  demás casos usa el origen de la API. El resultado se guarda en `<nombre>.upload.json`
  (`url`, `id`, `deleteToken`, `host`, `uploadedAt`).

## Consecuencias

- La clave queda en texto plano en `%APPDATA%\OtomachiClips\ui-prefs.txt`, con los permisos del
  perfil de Windows. El ajuste la oculta y el informe de diagnóstico filtra su valor.
- La reanudación se hace durante la subida en curso. El archivo de metadatos se crea al finalizar;
  se borra junto al clip local y el fichero remoto se conserva.
- La integración vive en WinUI y su biblioteca Core.
