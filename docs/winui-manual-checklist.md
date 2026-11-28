# Comprobación manual de paridad WinUI 3 (15 min)

Complemento de `docs/winui-parity.md`. Aquí están los puntos que siguen en `[~]` o `[ ]` porque
`apps/otomachi-winui/tests/ui-smoke.ps1` no puede demostrarlos (necesitan juego, oído, red real,
cambios del sistema o decisión humana). Usa tu instalación normal; **no hace falta aislar** nada.
Marca cada punto a mano y vuelve a `docs/winui-parity.md` para cambiarlo a `[x]` si pasa.

## Inicio y avisos

- **Estado «Recuperando la captura»** — Con el motor capturando, cambia el origen a una ventana que no
  esté disponible (Ajustes → Pantalla/ventanas) y vuelve. Esperado: el estado dice «Recuperando la
  captura…» y vuelve a «Grabando: …» sin reiniciar la app.
- **Problemas: último error, error de guardado y aviso del motor** — Fuerza un error de guardado (por
  ejemplo, una carpeta de clips sin permisos) y mira Inicio → Problemas. Esperado: el mensaje concreto
  aparece y desaparece cuando se corrige.
- **Aviso sobre un juego real** — Abre un juego a pantalla completa (mejor si es exclusiva) y guarda un
  clip con el atajo. Esperado: el aviso se ve sobre el juego, sin bordes, no roba el foco y no sale en
  Alt+Tab; en pantalla exclusiva puede no verse (limitación conocida).
- **Voces al guardar (escucharlas)** — Ajustes → Sonido al guardar activado, volumen 45, guarda varios
  clips seguidos. Esperado: se oyen voces distintas (`ok_1`…`ok_6`), y `error`/`no_space` en los fallos.
  El smoke prueba selección/volumen y los WAV, pero **no puede oírlas**.

## Biblioteca

- **Refresco desde atajo o bandeja** — Con la biblioteca abierta, guarda con `Ctrl+Shift+F9` y desde
  el menú de la bandeja. Esperado: el contador y las tarjetas se actualizan solos en ~1 s.
- **Subir y Copiar enlace** — Sobre un clip, abre «Acciones del clip» → `Subir`. Esperado: aparece
  `Subiendo…`, luego `Copiar enlace` y el enlace se copia al portapapeles.
- **Mostrar en carpeta / abrir carpeta / F5** — En Clips pulsa los dos botones y depois F5.
  Esperado: se abre el Explorador en la carpeta correcta y la rejilla se recarga sin perder la selección.
- **Borrar desde el menú de la tarjeta** — Acciones del clip → `Borrar`, confirma. Esperado: diálogo
  «Borrar clip», y desaparecen `.mp4`, `.clip` y `.jpg` sin tocar ficheros fuera de la carpeta.
- **Mensajes del reproductor** — Abre un `.clip` antiguo, un MP4 dañado y un vídeo HEVC/AV1 sin
  extensión. Esperado: el mensaje explica cada caso en lugar de fallar en silencio.

## Ajustes

- **FPS, bitrate, resolución y códec** — Ajustes → Calidad «Personalizado», cambia FPS, bitrate,
  resolución y códec. Esperado: «Guardado» junto a cada control y `GetConfig` del motor devuelve los
  valores nuevos (con HEVC/AV1 puede pedir la extensión de Microsoft Store).
- **Pantalla / juego automático / ventanas** — Cambia entre pantallas y activa «Mostrar ventanas».
  Esperado: la lista se rellena con monitores/ventanas reales y el motor reinicia la captura sin error.
- **Audio del sistema, micrófono y dispositivo** — Activa/desactiva ambos y elige un micrófono real.
  Esperado: «Guardado» y los clips posteriores llevan (o no) la pista de audio esperada.
- **Iniciar con Windows** — Activa y desactiva el interruptor. Esperado: aparece/desaparece el valor
  `OtomachiClips` en `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`; no cambies otros valores.
- **Carpeta de clips: aplicar / restablecer / abrir** — Prueba `Cambiar…` (selecciona y cancela),
  `Restablecer` y `Abrir carpeta`. Esperado: la ruta mostrada cambia solo al confirmar y se abre la
  carpeta efectiva.
- **Probar conexión de subida real** — Rellena host/clave de tu Media Host y pulsa «Probar conexión».
  Esperado: mensaje `neo · https://tu-host` o el error de red correspondiente, sin filtrar la clave.

## Sistema, escala y tema

- **Bandeja: ejecutar entradas y clic izquierdo** — Clic derecho → cada una de las seis entradas; clic
  izquierdo sobre el icono. Esperado: se abren Inicio y Guardar clip, se alterna replay, se cierra la
  app o el motor según la entrada, y el clic izquierdo abre/restaura la ventana.
- **Progreso y errores de subida en el aviso** — Sube un clip grande y luego corta la red. Esperado:
  el aviso muestra `Subiendo… N %`, `Enlace copiado` o `No se pudo subir` con el motivo.
- **Migración de `ClipCore` / Tauri NSIS** — Si tenías la versión antigua, desinstálala desde
  Configuración > Aplicaciones antes de usar esta: la verificación de la fase 3 no encontró
  `%LOCALAPPDATA%\OtomachiClips\otomachi-desktop.exe` ni el valor `OtomachiClips` en `Run`, así que
  no se pudo probar la convivencia. Esperado: las carpetas y el autoarranque `ClipCore` pasan a
  `OtomachiClips` sin perder clips.
- **Escalas 150 % y 200 %** — En Configuración de Windows cambia la escala, reinicia la app y abre las
  tres páginas. Esperado: texto sin cortar y controles dentro de la ventana (mide `BoundingRectangle`
  como en ADR-029). El smoke solo pudo ejecutarse al 100 %: cambiar la escala del sistema toca la
  configuración del usuario, así que no se automatizó.
- **Tema claro** — Pon Windows en modo claro, reinicia la app y recorre Inicio/Clips/Ajustes. Esperado:
 contrastes y bordes legibles, sin texto recortado. `ui-smoke.ps1 -LightTheme` comprobó el layout con
 `AppsUseLightTheme=1` y restauró el valor original, pero el aspecto es una comprobación visual.

## Entrega

- **`Setup.exe` / instalación sobre Tauri** — Ver `docs/winui-parity.md` y el resultado de la fase 3.
- **Origen de actualizaciones y firma** — Fuera de alcance (ADR-029): Velopack está listo, falta dónde
  publicar y un certificado. No marcar hasta que existan.
