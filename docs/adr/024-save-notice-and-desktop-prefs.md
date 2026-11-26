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
  (`CLIPCORE_CONFIG` o la ruta por defecto) con `overlay=` y `sound=`, ambos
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
