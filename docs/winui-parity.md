# Paridad del dashboard WinUI 3 (ADR-029)

Inventario sacado del código de `apps/otomachi-desktop` (29 comandos, `ui/`, bandeja, aviso).

- `[x]` verificado en la app WinUI en ejecución (compilada con Native AOT).
- `[~]` implementado; sin comprobar a mano en la app (si hay prueba automática, se indica).
- `[ ]` pendiente.

Verificación del 2026-11-26, en un entorno aislado (pipe, biblioteca y configuración temporales).
Ampliación del 2026-11-27: `apps/otomachi-winui/tests/ui-smoke.ps1` pasó dos veces seguidas (y una
tercera con `-LightTheme`), siempre con pipe/config/DB/prefs temporales y `AppsUseLightTheme`
restaurado. Lo que comprobó ese script se marca `(ui-smoke)`; el resto queda en
`docs/winui-manual-checklist.md`.

## Inicio
- [x] Estado de Instant Replay: activado y sin conexión
- [~] Estado «Recuperando la captura»
- [x] Resumen de grabación: fuente, resolución, fps, códec y encoder
- [x] Texto del atajo y duración que guarda (ui-smoke: `HotkeyText` con `Ctrl+Shift+F9` y `1 min`)
- [x] Botón «Guardar clip»
- [x] Problemas: sin conexión y atajo no registrado
- [~] Problemas: último error, error de guardado y aviso del motor (prueba de `Format.Problems`)
- [x] Últimos clips
- [x] Enlace «Ver todos» (ui-smoke: invoke → página Clips con `1 clip`)
- [x] Estado del motor y reconexión automática
- [x] Botón «Reconectar» (ui-smoke: motor detenido → `Motor sin conexión` → reconectar → `Motor conectado`)

## Biblioteca
- [x] Cuadrícula con miniatura, fecha, duración, resolución y fps
- [x] Funciona sin motor (ui-smoke: con el motor detenido la biblioteca sigue mostrando el clip; `LibraryTests`)
- [x] Contador en la navegación
- [~] Refresco cuando se guarda desde el atajo o la bandeja
- [x] Marca de «subido»
- [~] Botones «Subir» y «Copiar enlace»
- [~] Mostrar en carpeta, abrir carpeta, actualizar (F5)
- [x] Borrar con confirmación desde el reproductor, con el vídeo abierto (`.mp4`, `.clip`, `.jpg`)
- [x] Supr sobre una tarjeta abre la confirmación
- [~] Borrar desde el menú de la tarjeta
- [x] Reglas de borrado seguro: fuera de las carpetas, `..`, uniones, ficheros bloqueados (`LibraryTests`)
- [x] Reproductor con duración, resolución, fps, tamaño y fecha
- [~] Mensajes: `.clip` antiguo, fichero dañado, falta la extensión HEVC/AV1

## Ajustes
- [x] Duración y calidad llegan al motor; «Personalizado» muestra FPS y bitrate
- [x] Atajo capturado desde el teclado
- [x] «Guardado» junto al control
- [~] Error del motor junto al control y vuelta al valor real (el error se prueba en `EngineContractTests`)
- [~] Instant Replay, FPS, bitrate, resolución y códec
- [~] Pantalla / juego automático / ventanas
- [~] Audio del sistema, micrófono y dispositivo
- [x] Selector de carpeta: se abre y se puede cancelar
- [~] Carpeta de clips: aplicar, restablecer, abrir
- [~] Iniciar con Windows (lógica probada con un valor de registro desechable)
- [x] Botón «Probar» del sonido sin errores (volumen 0)
- [x] Aviso y sonido: interruptores y volumen (ui-smoke: `SaveSound` y `Volume` → `ui-prefs.txt`)
- [x] Subida: lee host, clave y «automática»
- [x] Subida en trozos de clips > 90 MiB con sesión reanudable (`ChunkedUploadTests`; ADR-028)
- [~] Subida: editar los campos y «Probar conexión» desde la pantalla (`UploadTests`)
- [x] Motor: datos de conexión y «Detener motor» con confirmación (ui-smoke: `InfoPipe`/`InfoDatabase`/`InfoConfig` y diálogo `Detener`)

## Sistema
- [x] Arranca el motor de su carpeta si no responde
- [x] Cerrar la ventana la oculta en la bandeja
- [x] Bandeja: el menú muestra las seis entradas
- [~] Bandeja: ejecutar cada entrada y clic izquierdo para abrir
- [x] Aviso: sin foco, clics lo atraviesan, fuera de Alt+Tab, excluido de la captura, se oculta solo
- [~] Aviso sobre un juego real (ventana, sin bordes y pantalla completa)
- [~] Voces al guardar: escucharlas (selección, volumen y WAV con pruebas)
- [x] Subida automática contra un Media Host local: enlace válido y copiado
- [~] Progreso y errores de subida en el aviso
- [~] Migración de carpetas y autoarranque de `ClipCore` (la de carpetas, con prueba)
- [x] Variables `OTOMACHI_PIPE`, `OTOMACHI_DB`, `OTOMACHI_CONFIG`

## Mejoras sobre la app actual
- [x] Instancia única: un segundo arranque muestra la ventana existente
- [x] Color de énfasis del sistema
- [~] Tema claro (sigue al sistema; solo se vio el oscuro)
- [x] Biblioteca en cuadrícula
- [x] Búsqueda sin resultados
- [x] Orden (ui-smoke: combo `Ordenar` → `Más antiguos`, la biblioteca sigue coherente)
- [x] Indicador de llenado del búfer
- [x] `--background` arranca en la bandeja; un segundo arranque así no abre ventana
- [x] Registro propio de errores (`%APPDATA%\OtomachiClips\logs\app.log`)
- [x] La clave de API no se reenvía en redirecciones (`UploadTests`)

## Diseño (ver «Reglas de diseño» en ADR-029)
- [x] Marca en el panel lateral; barra de título del alto de los botones de ventana
- [x] Columna, cabecera y márgenes iguales en todas las páginas, medidos en tres tamaños
- [x] Rejilla alineada con la columna; resaltado y foco sobre el borde de la tarjeta
- [x] Controles de Ajustes de 280 px alineados; reproductor con tres botones iguales
- [x] Tamaño mínimo de ventana y panel compacto
- [ ] Escalas de pantalla distintas de 100 %
- [ ] Tema claro

## Entrega
- [x] 42 pruebas de `OtomachiClips.Core`, incluido el contrato con el motor Rust real
- [x] Versión portable generada por Velopack, ejecutada
- [x] `Setup.exe` ejecutado (2026-11-27): instalación silenciosa en carpeta temporal con app, motor y `sounds\`, acceso directo y clave de desinstalación; actualización 0.2.0 → 0.2.1 y desinstalación sin dejar carpeta, clave ni acceso directo
- [x] Comparación de consumo
- [x] README y `AGENTS.md` actualizados
- [ ] Origen de actualizaciones (Velopack está listo, falta dónde publicarlas)
- [ ] Firma de código
- [x] `apps/otomachi-desktop` retirado (2026-11-27): voces en `assets/sounds/`, tag local `tauri-final`, Tauri fuera del workspace
