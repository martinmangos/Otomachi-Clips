# Dashboard WinUI 3: comprobaciones a mano pendientes

Lo automático lo cubren las pruebas (`dotnet test`, `scripts/check.ps1`) y el CI. Aquí solo queda lo
que hay que mirar o escuchar en la app en ejecución. Para aislar las pruebas usa `OTOMACHI_PIPE`,
`OTOMACHI_DB` y `OTOMACHI_CONFIG`. **El motor no lee esas variables:** arráncalo antes con
`--pipe`, `--config` y `--output-dir` ([ADR-050](adr/050-diagnostic-report.md)); si lo arranca la app,
usa los ajustes reales.

## Inicio y biblioteca
- [ ] Estado «Recuperando la captura»
- [ ] Texto del atajo y duración que guarda (con atajo activo)
- [ ] Problemas: último error, error de guardado y aviso del motor
- [ ] «Ver todos», «Reconectar», orden de la biblioteca
- [ ] Refresco al guardar desde el atajo o la bandeja
- [ ] «Subir» y «Copiar enlace»
- [ ] Mostrar en carpeta, abrir carpeta, actualizar (F5), borrar desde el menú de la tarjeta
- [ ] Reproductor: `.clip` sin MP4, fichero dañado, falta la extensión HEVC/AV1

## Ajustes
- [ ] Instant Replay, FPS, nitidez, tamaño de imagen y formato desde la pantalla
- [ ] Error del motor junto al control y vuelta al valor real
- [ ] Selector: ventana minimizada, ventana que se cierra con el selector abierto, doble clic y «Elegir qué grabar…» de la bandeja
- [ ] Sonido del PC, micrófono y lista de dispositivos
- [ ] Carpeta de clips: aplicar, restablecer, abrir
- [ ] «Iniciar con Windows»: que arranque tras reiniciar sesión (escribir y quitar el valor ya se probó)
- [ ] Interruptores y volumen de aviso y sonido
- [ ] Guardar la clave de acceso en «Compartir» y volver a abrir Ajustes
- [ ] Información técnica y «Apagar» con confirmación
- [ ] «Exportar diagnóstico» en una instalación real: aviso, carpeta abierta, cancelar y lo que lleva el archivo

## Sistema
- [ ] Bandeja: ejecutar cada entrada y clic izquierdo
- [ ] Aviso sobre un juego real (ventana, sin bordes y pantalla completa)
- [ ] Escuchar las voces al guardar
- [ ] Subir un clip desde la biblioteca, comprobar el progreso y abrir el enlace copiado
- [ ] Cancelar desde el reproductor y volver a subir ese clip

## Aspecto
- [ ] Escalas de pantalla distintas de 100 %
- [ ] Tema claro

## Entrega
- [ ] Publicar un release en GitHub y actualizar desde él
- [ ] Firma de código (falta certificado)
