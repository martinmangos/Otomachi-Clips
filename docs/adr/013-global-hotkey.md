# ADR-013: Hotkey global de guardado en el engine

- **Fecha:** 2026-11-23
- **Estado:** Aceptado

## Contexto

`Ctrl+Shift+F9` vivía en el WebView del dashboard: solo funcionaba con esa ventana enfocada. El caso de uso (guardar una jugada con el juego a pantalla completa) queda excluido. Además, el motor sobrevive al cierre de la UI, así que el atajo debe depender del motor y no del dashboard.

## Decisión

1. **El hotkey vive en `clipcore-engine`** (`src/hotkey.rs`, Windows). Usa `RegisterHotKey` con ventana NULL en un hilo dedicado: el sistema entrega `WM_HOTKEY` a la cola de mensajes de ese hilo y `GetMessageW` lo bombea. No hace falta ventana oculta.
2. **Combinación:** `EngineConfig::hotkey_save` (por defecto `Ctrl+Shift+F9`), sobrescribible con `--hotkey <COMBO>`; `--no-hotkey` lo desactiva. Formato: modificadores `Ctrl`/`Shift`/`Alt`/`Win` sin repetir, más exactamente una tecla `A`-`Z`, `0`-`9` o `F1`-`F24`. Se exige al menos un modificador para no secuestrar una tecla suelta. Siempre se añade `MOD_NOREPEAT`.
3. **Acción:** cada pulsación llama a `save_replay("hotkey", replay_duration_seconds)` del mismo `EngineService` que usa IPC. Debounce de 1 s y sonido `MB_OK` tras guardar con éxito.
4. **Fallo no fatal:** si la combinación es inválida o ya está registrada (por otra aplicación o por otro registro), se emite `warn!` con el motivo y el motor sigue sin hotkey.
5. **Parada limpia:** `PostThreadMessageW(WM_QUIT)` y `join` al soltar el handle en el apagado.
6. **Un solo disparador:** se elimina el atajo del WebView; así una pulsación con el dashboard enfocado no guarda dos veces.
7. **Sin cambios de protocolo:** el combo no viaja por IPC. La UI muestra el valor por defecto como texto fijo.

## Consecuencias

- Una pulsación produce un guardado; el debounce absorbe rebotes y repeticiones.
- Si otra aplicación tiene la combinación registrada, el hotkey no funciona y el aviso solo aparece en el log. La UI no lo muestra todavía.
- `RegisterHotKey` lo procesa el sistema antes que la aplicación, pero no está verificado con juegos a pantalla completa exclusiva ni con anti-cheat. Hay que comprobarlo juego a juego.
- Pendiente: cambiar el combo desde la UI requiere persistir configuración (M10), porque el motor aún no lee TOML.

## Alternativas rechazadas

- **Ventana `HWND_MESSAGE` con `RegisterHotKey(hwnd)`:** funciona igual, con más código (clase de ventana y WndProc). Una cola de hilo propia basta.
- **Hook de bajo nivel (`WH_KEYBOARD_LL`):** ve todas las teclas, añade latencia y es intrusivo con anti-cheat. Excesivo para una combinación.
- **Atajo en Tauri (`tauri-plugin-global-shortcut`) o en el dashboard:** exige la UI abierta, contrario al requisito.
- **Combinaciones sin modificador:** se rechazan para no capturar teclas globales de uso normal.
