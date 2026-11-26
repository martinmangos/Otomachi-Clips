# ADR-024: Aviso de clip guardado y preferencias de escritorio

## Context
ADR-022 puso en `EngineStatus` lo necesario para avisar de un guardado
(`clips_saved`, `last_clip.source`, `last_save_error`), pero el dashboard solo
mostraba un toast interno: si el juego está en primer plano, el usuario no ve
nada. Además no había selector nativo de carpeta y la bandeja guardaba sin decir
de dónde venía el clip.

## Decision
- **Aviso (overlay).** Ventana Tauri `overlay` (`ui/overlay.html`), 340x68 px
  lógicos, sin decoración, transparente, siempre encima, fuera de la barra de
  tareas, no enfocable, transparente a los clics (`set_ignore_cursor_events`) y
  excluida de la captura con `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`.
  Se crea oculta al arrancar y se muestra en la esquina superior derecha del
  monitor principal (posición y tamaño escalados por DPI) con
  `ShowWindow(SW_SHOWNOACTIVATE)`, que no quita el foco al juego; se oculta sola
  a los 3 s. Un contador de generación evita que un temporizador viejo oculte un
  aviso nuevo.
- **Disparo.** El sondeo de la bandeja (ahora cada 500 ms) lee `EngineStatus` y
  `overlay::Tracker` recuerda `(clips_saved, last_save_error)`: si el contador
  sube muestra "✓ Clip guardado · N" con el origen (`hotkey`, `tray`, `ui`); si
  aparece un texto de error distinto muestra "✗ No se pudo guardar" una sola
  vez. El primer estado solo inicializa; con el motor desconectado el tracker se
  reinicia para que el siguiente arranque no dispare.
- **Sonido.** `PlaySoundW` con `SystemAsterisk` (ok) o `SystemExclamation`
  (error), `SND_ASYNC`, para no bloquear el sondeo.
- **Preferencias.** `ui-prefs.txt` junto a la configuración del motor
  (`OTOMACHI_CONFIG` o la ruta por defecto) con `overlay=` y `sound=`, ambos
  `true` por defecto. Las edita Ajustes → General; las lee la bandeja en Rust.
  No pasan por el motor: comandos `get_ui_prefs` / `set_ui_prefs`.
- **Selector de carpeta.** `SHBrowseForFolderW` (apartamento COM, ventana
  principal como propietario) en una tarea bloqueante; comando `pick_folder`.
  Ajustes → Clips permite cambiar la carpeta, restablecer la de la biblioteca y
  abrirla.
- **Origen en la bandeja.** Guardar desde la bandeja envía `source: "tray"`
  (`SaveReplay.source`, ADR-022), así el aviso dice de dónde salió el clip.
- **Ajustes reorganizados** en tarjetas (Instant Replay, Vídeo, Audio, Clips,
  General, Motor): captura de atajo (clic y pulsar combinación, Esc cancela),
  lista de micrófonos, resolución de salida, carpeta, autoarranque y los dos
  interruptores de escritorio. Los avisos no fatales del pipeline
  (`EngineStatus.warning`, ADR-023) se listan como problemas.
- `capabilities/default.json` incluye la ventana `overlay`.

## Consequences
- El aviso no inyecta nada en el juego (spec §17 R9): se ve sobre juegos en
  ventana o sin bordes. El pantalla completa exclusivo puede taparlo; es un
  límite de Windows, no un fallo.
- Es una segunda webview: memoria extra y se crea aunque el aviso esté apagado
  (solo se muestra si la preferencia está activa).
- El sondeo a 500 ms abre dos conexiones de Named Pipe por segundo; el guardado
  se ve casi al instante.
- `ui-prefs.txt` es solo del escritorio: el motor y la CLI lo ignoran; borrarlo
  restaura los valores por defecto.
- La exclusión de captura la respeta WGC; un futuro fallback por DXGI Desktop
  Duplication (no implementado) sí grabaría el aviso.

## Limits (shortcuts)
- Sin aviso en pantalla completa exclusivo ni HDR verificado.
- Sin verificar a mano: sonido con auriculares, multi-monitor con DPI distinto y
  el menú de la bandeja (sin test automático).
- El escalado del aviso usa solo el monitor principal.

## Addendum: voces al guardar (2026-11-26)
- El sonido al guardar ya no es `SystemAsterisk`: se reproducen WAV de voz desde `sounds/` junto al exe (`ok_1..6.wav` al azar sin repetir seguidos, `error.wav`, `no_space.wav` cuando el error empieza por "No hay espacio en disco"). Si falta la carpeta o el fichero, no suena nada (nunca un sonido de Windows), sin error.
- Volumen: `sound_volume` (0-100, defecto 45) en `ui-prefs.txt`; los ficheros antiguos sin la clave usan el defecto. `PlaySoundW` no tiene volumen, así que las muestras (PCM16/24/float32) se escalan en memoria y se reproducen con `SND_MEMORY|SND_ASYNC`; el buffer se guarda en un `static` hasta la siguiente reproducción.
- Los WAV NO van en git (licencia del banco de voces incierta): `.gitignore` los excluye y `scripts/import-sounds.ps1 -Source <dir>` los recrea. `sounds/.gitkeep` hace que el glob `sounds/*` del overlay de instalador (`resources`) siempre case; `build-portable.ps1` copia los `.wav` si existen. En desarrollo se busca también `apps/otomachi-desktop/sounds` (ruta de compilación).
- Ajustes: deslizador de volumen + botón "Probar" (desactivados con el sonido apagado).

## Addendum: aviso estilo toast de Windows 11 (2026-11-26)
- La ventana pasa a 372x100 px lógicos (la tarjeta visible mide 340x68; el resto deja sitio a la sombra CSS sin recortarla) con margen de 8 px a la esquina del monitor principal. La webview es transparente (`transparent(true)`, `html,body{background:transparent}`): no aparece rectángulo blanco ni negro.
- Animación en la página (transiciones CSS): entrada 200 ms ease-out con deslizamiento de 12 px desde la derecha, salida 250 ms ease-in. Rust muestra la ventana con `SW_SHOWNOACTIVATE` y emite `overlay-show` (la página añade la clase `in`); al acabar los 3 s emite `overlay-hide`, espera 260 ms y solo entonces hace `SW_HIDE`. Un guardado repetido emite otro `overlay-show`: la página no repite la entrada (la clase ya está) y reinicia la barra de progreso; el contador de generación cancela la salida pendiente. `prefers-reduced-motion`: sin deslizamiento y fundido de 100 ms.
- Diseño: tarjeta oscura semitransparente (0.92), radio 8 px, borde de 1 px, sombra suave, avatar `brand.png` circular de 36 px, título "Clip guardado" y detalle "Últimos 60 s · 120 fps" (duración de `last_clip` y fps de `EngineStatus`); error con acento rojo, título "No se pudo guardar" y el texto del motor. Barra fina inferior de 3 s con la espera restante. El `detail` de un error sigue alimentando la voz `no_space` (sounds.rs sin cambios).
- Sin acrílico real: el desenfoque del fondo no es posible fuera de la webview; es una aproximación visual. Sigue sin foco (`focusable(false)`), sin barra de tareas y transparente a los clics.
