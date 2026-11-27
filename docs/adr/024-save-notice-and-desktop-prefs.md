# ADR-024: Aviso de clip guardado, voces y preferencias de escritorio

## Context
ADR-022 puso en `EngineStatus` lo necesario para avisar de un guardado
(`clips_saved`, `last_clip`, `last_save_error`). Un mensaje dentro del dashboard no basta: con el
juego en primer plano el usuario no lo ve.

## Decision
- **Aviso.** `NoticeWindow`: ventana WinUI de 340×68 px lógicos, sin foco
  (`WS_EX_NOACTIVATE`, `Show(activateWindow: false)`), transparente a los clics, fuera de Alt+Tab y
  excluida de la captura (`WDA_EXCLUDEFROMCAPTURE`). Aparece arriba a la derecha del monitor
  principal, escalada a su DPI, y se oculta sola a los 3 s. La entrada se anima salvo que Windows
  tenga las animaciones desactivadas. Se crea con el primer aviso.
- **Disparo.** `SaveTracker` compara estados consecutivos del motor: si `clips_saved` sube muestra
  «Clip guardado» con la duración y los fps; si aparece un texto nuevo en `last_save_error` muestra
  «No se pudo guardar». El primer estado solo inicializa y al perder el motor se reinicia.
- **Voces.** WAV en `sounds/` junto al exe: `ok_1..6.wav` al azar sin repetir seguidos, `error.wav` y
  `no_space.wav` cuando el error empieza por «No hay espacio en disco». Si falta el fichero no suena
  nada (nunca un sonido de Windows). `PlaySoundW` no tiene volumen, así que las muestras (PCM16,
  PCM24 o float32) se escalan en memoria y se reproducen con `SND_MEMORY | SND_ASYNC`. El motor no
  emite sonidos. Las fuentes están en `apps/otomachi-winui/sounds/` (versionadas, ver `CREDITS.md`);
  `scripts/import-sounds.ps1` las regenera desde el pack original.
- **Preferencias.** `ui-prefs.txt` junto a la configuración del motor (`OTOMACHI_CONFIG` o la ruta
  por defecto): `overlay`, `sound`, `sound_volume` (0-100, defecto 45) y las de subida (ADR-028).
  Solo las usa el escritorio; no pasan por el motor.
- **Origen.** Cada guardado dice de dónde sale (`SaveReplay.source`: `ui`, `tray`; `hotkey` lo pone
  el motor).

## Consequences
- El aviso no inyecta nada en el juego (spec §17 R9): se ve sobre juegos en ventana o sin bordes. La
  pantalla completa exclusiva puede taparlo; es un límite de Windows.
- La exclusión de captura la respeta WGC; un futuro respaldo por DXGI Desktop Duplication (no
  implementado) sí grabaría el aviso.
- Borrar `ui-prefs.txt` restaura los valores por defecto.
- `OTOMACHI_NOTICE_CAPTURABLE=1` quita la exclusión de captura, solo para poder fotografiar el aviso
  al probarlo.

## Limits (shortcuts)
- El aviso usa solo el monitor principal.
- Sin verificar a mano: las voces a oído, el aviso sobre un juego real y monitores con DPI distinto.
