# Banco de pruebas

Mide cuánto cuesta grabar y comprueba que los clips salgan bien. Decisiones, definiciones y límites en [ADR-035](../docs/adr/035-benchmark-harness-and-frame-pacing.md) y [ADR-036](../docs/adr/036-small-changes-do-not-take-slots.md). Para medir un juego real, ver [docs/PERFORMANCE.md](../docs/PERFORMANCE.md).

**Antes de ejecutar:** aparece una ventana sin bordes siempre visible en la pantalla principal y la GPU elegida se carga. `Esc` cierra la ventana (esa prueba queda como fallida). No uses el equipo si quieres cifras comparables, y deja el cursor fuera de la ventana de prueba salvo que quieras medir ese caso.

## Ejecutar

Requiere FFmpeg y FFprobe en el `PATH` o en `OTOMACHI_FFMPEG_DIR`.

```powershell
.\scripts\bench.ps1 -Profile Smoke
```

```powershell
.\scripts\bench.ps1 -Profile Quick -PreviousEngine C:\ruta\al\motor-anterior\otomachi-engine.exe
```

| Perfil | Para qué | Duración aproximada |
|---|---|---|
| Smoke | Comprobar que todo el recorrido funciona. 1 repetición: no sirve para comparar. | 2 min |
| Quick | Comparar dos versiones con la GPU saturada y sin límite de FPS. | 30 min (18 con `-Repetitions 3`) |

Una sola tanda de 3 repeticiones puede engañar: en la misma sesión, el 1 % low de la carga saturada salió mejor, igual y un 7 % peor entre la versión anterior y versiones casi idénticas de la nueva. Ante una diferencia, repite con 5 repeticiones.

El motor anterior (condición C) se compila desde el commit que se quiera comparar, en otra carpeta (`git worktree add`), y se pasa con `-PreviousEngine`. Sin él, C se omite. Tiene que incluir `OTOMACHI_METRICS` para que haya tiempos por etapa.

Otras órdenes de `target\release\otomachi-bench.exe`:

```powershell
target\release\otomachi-bench.exe inventory
```

```powershell
target\release\otomachi-bench.exe validate C:\ruta\clip.mp4 --seconds 15 --fps 60
```

`validate` espera un clip de la ventana de prueba; en otros clips el marcador sale como ilegible.

## Sonda de captura y cursor

La sonda captura **sin el motor** y dice qué cuadro de la carga trae cada entrega de Windows, cuándo se marcó, cuándo llegó y cuánto cambió. Con `--spawn` lanza ella la carga:

```powershell
target\release\otomachi-bench.exe probe OtomachiProbe --spawn 1280x720@60 --seconds 30 --out benchmarks\results\sonda
```

Añade `--monitor` para capturar la pantalla (la carga debe estar arriba a la izquierda de la principal) y `--no-cursor` para no capturar el cursor. Escribe `<out>.csv`, `<out>.json` (repetidos, perdidos, huecos de más de 50 ms) y `<out>.frames.csv` (cada `Present` de la carga). `--stall-ms n` deja de recoger entregas `n` ms cada 2 s, y `--adapter high-performance` dibuja la carga en la otra GPU.

`hazard` comprueba que Windows no reescriba un cuadro devuelto mientras la GPU aún tiene que leerlo, algo de lo que depende la ruta sin copia ([ADR-046](../docs/adr/046-a-clip-with-a-frame-out-of-order.md)). Abre una ventana unos 20 s y sale con código 1 si alguna lectura vio otra imagen. Conviene repetirlo en cada equipo o controlador distinto. `--via convert|copy|unsent` elige cómo lee; también admite `--adapter`, `--pool n` y `--trials n`:

```powershell
target\release\otomachi-bench.exe hazard --trials 60
```

El cursor de las pruebas se mueve solo y **mueve tu ratón de verdad**; al acabar lo devuelve a su sitio. Patrones `still`, `circle` y `sweep`; centro, radio y segundos:

```powershell
target\release\otomachi-bench.exe cursor circle 640 400 200 330
```

## Escenarios disponibles

| Escenario | Qué compara |
|---|---|
| `smoke.toml`, `quick.toml` | Coste sobre la carga (perfiles de `bench.ps1`). |
| `cursor-window.toml`, `cursor-screen.toml` | Cuadros repetidos con el cursor sobre la captura: ventana y pantalla completa. Lanza a la vez `cursor circle` (centro 640 400 radio 200, o 1280 720 radio 300). |
| `cadences.toml` | Fuentes de 30 a 180 fps y sin límite, grabadas a 60. |
| `late-frames.toml` | Carga a 60 fps que satura la GPU integrada: sus cuadros llegan tarde a la captura ([ADR-047](../docs/adr/047-late-frames.md)). Con `--env OTOMACHI_METRICS_TRACE=1` guarda cada decisión del ritmo. |
| `profiles.toml` | Cargas parecidas a juegos con fases que cambian, sin y con la app ([ADR-037](../docs/adr/037-game-like-loads.md)). Unos 30 min; carga mucho la GPU y la CPU. |
| `cost.toml` | Cuánto le quita grabar a la carga con la GPU integrada al límite. Para atribuirlo, cambia una cosa cada vez en una copia (`engine.fps`, `engine.resolution`) o con `--env`. |

Las fases de `profiles.toml` están en `timelines/`; cada una tiene sus parámetros comentados al principio del archivo. El informe añade por fase fps, p99, GPU, CPU, memoria de video, uso de cada motor de GPU y los cuadros repetidos del clip frente a 1 − fps/60. Ese valor es una cota baja: con fps que oscilan alrededor de 60 la obligada es mayor.

Se ejecutan con `target\release\otomachi-bench.exe run benchmarks\scenarios\<nombre>.toml --out <carpeta>`. Con `engine.monitor = true` se graba la pantalla; la carga debe cubrirla (`width = 0`, `height = 0`) para que los clips solo contengan la carga. El replay no puede pasar de 60 s (ADR-027). Cada prueba guarda además el `frames.csv` de la carga.

El ritmo con que Windows compone la captura depende de las pantallas ([ADR-047](../docs/adr/047-late-frames.md)). `tools/profiling/Invoke-AtRefreshRate.ps1` ejecuta algo con la pantalla principal a otra frecuencia: solo modos que admite, sin guardarlos en Windows, y restaura la original aunque el proceso se corte. La pantalla se apaga un instante en cada cambio.

```powershell
.\tools\profiling\Invoke-AtRefreshRate.ps1 -Hz 165 -Command { target\release\otomachi-bench.exe run benchmarks\scenarios\late-frames.toml --out <carpeta> }
```

## Comparar con OBS u otra grabadora

La condición `E` mide otra grabadora igual que la app ([ADR-039](../docs/adr/039-comparison-with-obs.md)). Para OBS hace falta una **copia portátil** del OBS instalado (no se toca el tuyo ni su configuración); una sola vez, desde la raíz del repositorio:

```powershell
robocopy "$env:ProgramFiles\obs-studio" target\tools\obs-bench /E /XF uninstall.exe
```

```powershell
Set-Content target\tools\obs-bench\portable_mode.txt ""
```

Después, un escenario con `conditions = ["A", "D", "E"]`:

```powershell
target\release\otomachi-bench.exe run <escenario.toml> --out <carpeta> --external "python -I tools/compare/obs_driver.py --adapter 0 --encoder nvenc"
```

Para que OBS trabaje en la GPU integrada de una laptop híbrida hay que elegir «Ahorro de energía» para el `obs64.exe` **de la copia** en Configuración → Pantalla → Gráficos de Windows, y quitarlo al terminar; entonces la integrada es el adaptador 0 y se usa `--encoder qsv`. QSV ligero: `--preset TU7 --set latency=low`.

`--adapter` es el índice de la GPU en OBS (lo dice su log); `--encoder` `nvenc` o `qsv`; `--method` `window` o `game`; `--set clave=valor` (repetible) fija un ajuste del codificador, y el log de OBS (`target/tools/obs-bench/config/obs-studio/logs`) dice los que usó. El esfuerzo del codificador cambia el resultado: mide más de un ajuste. NVENC ligero: `--set preset=p1 --set tune=ull --set multipass=disabled --set lookahead=false --set adaptive_quantization=false`. Cualquier otra grabadora sirve si su orden acepta `start`, `save` y `stop` como describe el ADR. La latencia de guardado de `E` incluye arrancar Python.

## Calidad de imagen

`scenarios/quality.toml` graba una escena parecida a un juego a 60 fps sin saturar la GPU ([ADR-040](../docs/adr/040-picture-quality.md)). Hay que conservar los clips y después medirlos; necesita un FFmpeg con `libvmaf` y la carga compilada en `release`:

```powershell
target\release\otomachi-bench.exe run benchmarks\scenarios\quality.toml --out <carpeta> --keep-clips
```

```powershell
python -I tools\compare\quality.py measure <carpeta>
```

Escribe `quality.json` (VMAF, VMAF NEG, PSNR-Y, SSIM, color a resolución completa en `full_colour`, bitrate real, fórmula de color detectada y etiquetas del clip). No compares el color a media resolución: favorece a quien lo reduzca con el mismo filtro que la referencia. `quality.py check <carpeta>` comprueba la propia medida. Para comparar grabadoras: misma escena, varios `bitrate_kbps` y comparar al bitrate **real**. Con OBS, `conditions = ["E"]` y `--external`. Medir tarda unos 40 s por clip y usa todo el procesador: hazlo después de grabar.

## Audio y sincronización

`scenarios/av-sync.toml` graba el sonido del PC mientras la carga emite clics ([ADR-042](../docs/adr/042-audio-video-sync.md)). El PC debe estar **desbloqueado y con la pantalla encendida** durante toda la tanda (como en cualquier otra: el banco marca error si los clips apenas cambian). **Se oyen pitidos y los clips contienen todo lo que suene en el PC:** no reproduzcas nada más y bórralos después. Con `click_gaps = true` en la carga hay silencios periódicos.

```powershell
target\release\otomachi-bench.exe run benchmarks\scenarios\av-sync.toml --out <carpeta> --keep-clips
```

```powershell
python -I tools\compare\avsync.py <carpeta>
```

Con OBS, añade `--desktop-audio` a su orden. Compara tandas entre sí y con la misma referencia de video (`--video present` la fuerza): el valor aislado no es lo que llega al oído.

## Coste por etapas

`scenarios/ablation.toml` compara grabar (D) con el motor cortado después de cada etapa ([ADR-044](../docs/adr/044-cost-by-stage.md)). Los cortes (`OTOMACHI_BENCH_CUT`) solo existen cuando el banco mide (`OTOMACHI_METRICS`) y no producen clips.

| Condición | Qué hace el motor |
|---|---|
| `Acquire` | recibe y elige cuadros igual que al grabar y los devuelve al momento |
| `Retain` | además los retiene |
| `Convert` | además convierte cada turno a NV12, sin codificar |
| `Prepared` | casi no captura y codifica dos imágenes convertidas una sola vez |
| `Still` | casi no captura; convierte y codifica los dos últimos cuadros |

Las etapas no suman necesariamente el total: comparten memoria y energía.

`scenarios/delivery.toml` graba con un `MinUpdateInterval` fijo, `Wide` (15 ms), `Mid` (13,9 ms; descartado en [ADR-048](../docs/adr/048-delivery-interval-and-regularity.md)) o `Dense` (1 ms), en vez del adaptativo (`OTOMACHI_BENCH_DELIVERY_US`, solo mientras el banco mide). Lo que Windows puede entregar depende de a cuántos Hz compone en ese momento; `probe --min-interval-us` lo mide.

## Grabar con otra GPU

`scenarios/gpus-igpu.toml` y `gpus-dgpu.toml` comparan la app con grabar todo en la GPU de alto rendimiento (`HighAll`) o solo codificar allí (`Split`), con la carga en cada GPU ([ADR-045](../docs/adr/045-recording-on-another-gpu.md)). Solo tienen sentido en un PC con dos GPU. Usan la compilación del motor que pide al driver la GPU de alto rendimiento, `otomachi-engine-gpu.exe` ([ADR-053](../docs/adr/053-recording-on-the-gpu-that-draws.md)); el banco arranca los motores sin cambio automático de GPU:

```powershell
cargo build --release -p otomachi-engine
```

```powershell
target\release\otomachi-bench.exe run benchmarks\scenarios\gpus-igpu.toml --out <carpeta> --high-performance-engine target\release\otomachi-engine-gpu.exe
```

La tanda de `gpus-dgpu.toml` calienta mucho la GPU: ejecútala siempre con la vigilancia térmica.

## PresentMon (pantalla y compositor)

Opcional ([ADR-043](../docs/adr/043-presentmon-and-saturated-cost.md)). Registra lo que llega a la pantalla, el modo de presentación y cuánta GPU gasta cada proceso, incluido el compositor de Windows. Necesita permisos de administrador **solo para PresentMon**: desde una PowerShell normal, Windows pide confirmación (el aviso muestra «Intel Corporation»). Requiere PresentMon 2.6.0 de consola en `target\tools\` (el script comprueba hash y firma) y escribe dentro de `benchmarks\results`. Graba un tiempo fijo y termina solo, porque un programa sin elevar no puede pararlo antes: pide más segundos de los que dure la tanda.

```powershell
.\tools\profiling\Start-PresentMon.ps1 -Out benchmarks\results\traza -Seconds 4200
```

Se lanza el banco después y, cuando PresentMon termina (hasta entonces mantiene el CSV bloqueado):

```powershell
python -I -B tools\compare\presentmon.py <carpeta de resultados> benchmarks\results\traza\presentmon.csv --json <salida.json>
```

El «tiempo de Present a pantalla» es una estimación por software, no la latencia desde el ratón o el teclado.

## Vigilancia térmica

Para tandas largas o de máxima carga. No necesita administrador ni cambia nada: registra la temperatura y los límites de la GPU NVIDIA (`nvidia-smi`), el consumo del procesador y los limitadores que expone Windows, y detiene el banco, con dos lecturas seguidas, si la GPU queda a 3 °C de su propio límite, Windows aplica un límite térmico pasivo o el procesador llega a 97 °C (`-CpuLimitCelsius`). La temperatura del procesador solo se lee en equipos ASUS, por su controlador ya instalado y solo para lectura ([ADR-049](../docs/adr/049-resistance-tests-and-cpu-temperature.md)); con `-RequireCpu`, no poder leerla también detiene el banco. La de zona de Windows se registra, pero en la laptop de pruebas no se movió de 27,9 °C.

```powershell
.\tools\profiling\Watch-Thermals.ps1 -Out <archivo.csv> -Until <archivo que lo termina>
```

`.\tools\profiling\Get-CpuTemperature.ps1 -Watch 60` muestra la temperatura del procesador, para compararla con otro monitor.

## Prueba de resistencia

Una sola grabación larga: recursos del motor en el tiempo, un clip cada cierto tiempo (validados al final) y parones ([ADR-049](../docs/adr/049-resistance-tests-and-cpu-temperature.md)). Usa la primera y única carga del escenario; `repetitions` y `measure_seconds` no cuentan. Acompáñala de la vigilancia térmica. Con estrés máximo sin supervisión, solo con la vigilancia en `-RequireCpu`.

```powershell
target\release\otomachi-bench.exe soak benchmarks\scenarios\soak.toml --out <carpeta> --minutes 30 --save-every 120
```

Escribe `report.md`, `soak.json`, `samples.csv` (incluye cuánta CPU y GPU 3D usa todo lo demás, sin nombres de programas) y `frames.csv` (cada cuadro de la carga). La pantalla se queda encendida mientras graba y la carga la cubre entera. Para saber dónde se pierde un cuadro, añade `--env OTOMACHI_METRICS_TRACE=1`: `metrics.jsonl` guarda cada decisión del ritmo y qué hizo la captura con cada entrega de Windows (unos 20 MB por hora). Si la tanda se corta, no habrá `frames.csv` y los clips quedan sin validar: usa `otomachi-bench validate <clip> --seconds 15 --fps 60` con cada MP4.

## Resultados

Cada ejecución escribe en su carpeta (`target\bench\<fecha>-<perfil>` con `bench.ps1`) `results.json` (datos completos: equipo, commit, escenario, cada prueba) y `report.md` (tablas), y los actualiza tras cada prueba. Los clips que pasan la validación se borran; los que fallan se quedan, como evidencia, y `--keep-clips` los conserva todos. No se versionan resultados ni clips: `benchmarks/results/` está en `.gitignore` (los resultados llevan rutas locales).

Código de salida: 0 correcto; 1 falló alguna prueba o clip; 2 no se pudo ejecutar.

## Escenarios

Están en `scenarios/` y forman parte de la comparación: cambiar uno invalida la comparación con ejecuciones anteriores.
