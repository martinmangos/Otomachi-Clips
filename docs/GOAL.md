# Goal: OtomachiClips — captura por ventana, calidad de clips, robustez y distribución

Repo: c:\Users\marti\Documents\otoclips (Rust, Windows 11, Tauri 2). Rama `main`, remoto `origin` (github.com/martinmangos/Otomachi-Clips).
Lee primero: AGENTS.md (contratos que no se rompen sin versionar), docs/STATE.md, docs/SPEC-GAP.md, docs/PERFORMANCE.md, docs/adr/026-*.md y 027-*.md.
Rust no está en PATH: `$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"`.
Máquina: RTX 3060 (NVENC), monitor 1080p a 143 Hz. Log del motor: %APPDATA%\OtomachiClips\logs\engine.log (línea de stats cada 60 s).
Producto: replay retroactivo. Clips de máximo 60 s, a 30, 60 o 120 fps. No graba sesiones largas.

## Reglas
- Reparte el trabajo por agente: `arquitecto` diseña y diagnostica, `implementador` escribe código y tests, `explorador` busca y lee.
- Haz el cambio más pequeño que funcione y reutiliza lo que ya existe. Todo código no trivial lleva su test.
- Haz un commit por tarea, en formato Conventional Commits. No hagas push sin pedírmelo.
- No rompas los contratos de AGENTS.md: serde de IPC, `EngineState`, `Capture`/`Encoder`/`Muxer`, esquema de `clips.db`. Tampoco cambies `CLIP_MAGIC = b"CLIPCORE"`.
- Cuando una decisión de arquitectura cambie, actualiza o crea su ADR. Actualiza docs/STATE.md al terminar cada tarea.
- Antes de compilar, cierra la app: `Stop-Process -Name otomachi-desktop,otomachi-engine -Force -ErrorAction SilentlyContinue`. Al terminar, vuelve a abrir `target\release\otomachi-desktop.exe`.
- Cierra cualquier ventana o proceso de prueba que abras. No abras juegos: pueden tener anticheat o pedir iniciar sesión.

## Tareas (en orden)
0. **Icono pendiente.** `apps/otomachi-desktop/icons/icon.ico` e `icon.png` tienen cambios sin commit (icono nuevo). Haz commit de ellos junto con este archivo. Después borra o actualiza `icons/make-icon.ps1`: dibuja el icono viejo y pisaría el nuevo.

1. **Captura por ventana o juego desde la UI.**
   - El motor ya acepta `process:<exe>` y `auto` (`parse_dynamic_source` / `resolve_dynamic`). Añade al selector de Pantalla en Ajustes las opciones "Juego automático" y "Ventana…", con una lista de las ventanas visibles.
   - Guarda en la config la opción que el usuario elige (`auto` / `process:<exe>`), no el pid.
   - Si el juego se reinicia o se cierra, la recuperación (ADR-020) tiene que volver a resolver `auto` / `process:` en vez de reintentar el pid muerto.
   - Hecho cuando: elegir una ventana captura solo esa ventana, cerrarla y reabrirla recupera la captura sin intervención, y hay tests de la resolución.

2. **Sincronización del audio al guardar.**
   - Hoy, en un clip de 60 s, el audio acaba 36–56 ms antes que el vídeo. Busca la causa: la cola del audio al guardar o un desfase constante.
   - Hecho cuando: con ffprobe, la diferencia entre las duraciones de vídeo y audio es de 20 ms o menos a 60 y a 120 fps, sin empeorar el resultado de HEAD.

3. **Guardado seguro.**
   - Escribe los clips (.mp4 y .clip) en un archivo temporal en la misma carpeta y luego renómbralo de forma atómica.
   - Comprueba que `free_space_bytes` se usa antes de guardar y que la UI muestra un aviso claro si no hay espacio.
   - Hecho cuando: hay tests de que un guardado interrumpido no deja archivos `.mp4` corruptos, y de que si falta espacio se avisa en vez de fallar en silencio.

4. **Miniaturas en la biblioteca.** Saca un frame del clip al guardarlo, en la GPU o con lo que ya hay en Media Foundation, y muéstralo en la lista de clips en lugar del icono genérico. No cambies el esquema SQLite: la ruta de la miniatura se deriva de `file_path`.

5. **CI.** Crea `.github/workflows/ci.yml` en `windows-latest` con los mismos pasos que `scripts/check.ps1`: fmt, clippy con sus flags y tests. Los tests de hardware real (GPU, WASAPI, WGC) tienen que saltarse solos si no hay hardware.

6. **Instalador.** Revisa que `scripts/build-installer.ps1` y `scripts/build-portable.ps1` generen OtomachiClips con el icono nuevo. Genera los dos y comprueba que el instalador instala, arranca y desinstala.

7. **Preparar la prueba con juego (el usuario juega).**
   - Deja `scripts/benchmark.ps1` listo para medir el impacto en un juego: FPS del juego con PresentMon con y sin el motor a 120 fps, y la línea de stats del motor. Ver docs/PERFORMANCE.md (ya hay una medición con Fortnite).
   - Escribe en docs/PERFORMANCE.md los pasos exactos para que el usuario lo ejecute.

8. **Respaldo para GPUs no NVIDIA (sin ese hardware).**
   - La ruta por GPU (ADR-026, paso 5) solo está probada con NVENC. La vuelta a CPU (`leave_gpu_path`) no tiene ningún test.
   - Añade una forma de forzar cada fallo: el MFT rechaza `MFT_MESSAGE_SET_D3D_MANAGER`, falla la creación del video processor y `encode_gpu` falla en marcha. Puede ser una variable de entorno de prueba o una inyección en el test.
   - Hecho cuando: hay un test por cada caso que confirma que el motor sigue capturando por la ruta CPU sin cortar el replay.

## Verificación final
- `.\scripts\check.ps1` pasa: fmt, clippy y tests.
- `cargo build --release -p otomachi-engine -p otomachi-desktop` no da warnings.
- Prueba a 120 fps con `cargo run --release -p otomachi-capture-win --example flip_source` (ver tests/performance/README.md). Cada línea de stats debe dar al menos 118 fps capturados, entre 119.5 y 120.5 codificados, como mucho 2 repetidos y 0 encodes lentos.

## Informe final
Para cada tarea, en 600 palabras o menos:
- qué se hizo
- qué commit lo contiene
- qué números se midieron
- qué quedó sin hacer y qué riesgos hay

Al final, incluye los pasos exactos para que el usuario haga la prueba con un juego (tarea 7).
