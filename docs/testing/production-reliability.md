# Cualificación de fiabilidad de Otomachi Clips

Fecha de referencia tecnológica 3 de diciembre de 2026. Ejecuta las tandas de captura reales una por vez. Conserva cada salida bajo `target/` o `benchmarks/results/`; un ZIP de diagnóstico se comparte solo por decisión del usuario.

## Comandos reproducibles

```powershell
pwsh -NoProfile -File scripts/prepare-diagnostics.ps1 -InstallSysinternals -InstallDotNet
cargo build --release --locked -p otomachi-engine -p otomachi-bench -p otomachi-gpu-workload
pwsh -NoProfile -File scripts/check.ps1
Push-Location apps/otomachi-winui
dotnet test --project tests/OtomachiClips.Core.Tests
Pop-Location
python -B tools/compare/test_reliability.py
python -B tools/compare/verify_memory_gate.py
python -I -B tools/compare/export_contention.py --engine target/release/otomachi-engine.exe --require-concurrent
pwsh -NoProfile -File scripts/measure-engine-states.ps1 -Engine target/release/otomachi-engine.exe -OutDir target/states-new -ReplaySeconds 60 -ContinuousSeconds 90
target/release/otomachi-bench.exe run benchmarks/scenarios/smoke.toml --out target/smoke-new --keep-clips
target/release/otomachi-bench.exe run benchmarks/scenarios/resource-regression.toml --previous-engine target/production-baseline/otomachi-engine.exe --out target/paired-new --keep-clips
pwsh -NoProfile -File scripts/build-installer.ps1 -OutputDir target/release-package-new
```

Los comandos `python` requieren un intérprete Python 3. Si Windows resuelve el alias de Microsoft Store sin un intérprete instalado, usa la ruta de un intérprete disponible. Para comparar, congela el ejecutable base, pasa su ruta a `-Engine` y `--engine`, y usa carpetas nuevas. Conserva hash, commit, cambios locales, perfiles de energía, versiones de driver y la escena. `smoke.toml` comprueba el recorrido breve. Para estimar una regresión de FPS, usa al menos varias repeticiones del mismo escenario con PresentMon, mismo foco, modo gráfico y límite de FPS. Revisa A/B/D, mediana, P95/P99, 1 % low, frames perdidos, latencia de guardado, CPU y GPU. Un único resultado del escritorio o una carga interrumpida solo sirve como diagnóstico.

`resource-regression.toml` alterna builds en la misma tanda. Usa C para el ejecutable congelado y D para el candidato. Para probar perfiles de Cargo sin modificar el normal, crea un perfil separado con `--config profile.production-probe.inherits='"release"'`, `lto='"thin"'`, `codegen-units=1` y `debug=1`. Compara tamaño, PDB, compilación y la misma carga con cada ejecutable.

## Partidas reales de 1, 8, 24 y 72 horas

```powershell
pwsh -NoProfile -File scripts/record-reliability.ps1 -OutDir target/session-01 -Minutes 60 -IntervalSeconds 15
python -I -B tools/compare/reliability.py target/session-01/resources.csv --warmup-s 90 --out target/session-01/report.json
```

Usa duraciones de 480, 1440 y 4320 minutos cuando haya sesiones apropiadas. Se puede usar `-ProcessId` para incluir un juego sin anotar su título. El observador se limita al periodo solicitado y escribe cada muestra. En el ZIP de la app, `replay resources` distingue payload, video, audio, generación retirada y retención adicional por exportación. `process resources` y `desktop resources` permiten asociar el crecimiento al PID. El log normal ya incluye cambios de flujo, fallback, guardados y recuperación. `OTOMACHI_GPU_DIAGNOSTICS=1` añade presupuesto y uso gráfico local y no local cada minuto en el proceso que captura.

Para el diagnóstico de GPU inicia el proceso con `RUST_LOG=info` si el entorno ya filtra los mensajes de información. `measure-engine-states.ps1 -Adapter power-saving -Source monitor:0` permite medir la ruta de un adaptador elegido en una pantalla distinta. Confirma qué dispositivo y encoder se abrieron leyendo el log.

Para observar una ventana real de 60 s bajo una carga sintética corta, reutiliza el mismo escenario pareado y cambia la duración de la grabación. Esto captura únicamente la ventana de la carga, sin audio. La prueba requiere que WGC pueda abrir esa ventana en la sesión interactiva.

```powershell
$scenario = Get-Content benchmarks/scenarios/resource-regression.toml -Raw
$scenario.Replace('measure_seconds = 12','measure_seconds = 65').Replace('replay_seconds = 8','replay_seconds = 60') | Set-Content target/soak-60s.toml
target/release/otomachi-bench.exe soak target/soak-60s.toml --out target/soak-60s --minutes 3 --save-every 60 --env OTOMACHI_GPU_DIAGNOSTICS=1 --keep-clips
```

La herramienta divide por PID/arranque y por huecos largos. `accumulated` suma intervalos observados sin duplicar el solapamiento del supervisor y el motor. `longest_continuous` se mide por tramo continuo de un proceso. Un PID que reinicia abre un tramo nuevo. Las duraciones solicitadas y el tiempo observable se reportan por separado.

Para activar un gate, usa `--budgets <json>`. Cada regla tiene `role`, `phase`, `metric`, `statistic`, `maximum` y `minimum_samples`. Las métricas de `resources.csv` admiten p50, p95, p99, peak, delta y slope_per_hour. Calibra límites por estado con varias ejecuciones comparables y conserva los CSV de referencia. El gate falla si falta una fase esperada o si las muestras son insuficientes. `test_reliability.py` incluye una señal creciente conocida, una plana, reinicios, huecos y un caso sin evidencia.

`verify_memory_gate.py` complementa esas pruebas con commit privado real, usando un proceso de laboratorio que retiene hasta 14 MiB y termina. Su umbral corresponde al tamaño del fixture.

## Matriz

| Escenario | Evidencia y aceptación | Cualificación restante |
| --- | --- | --- |
| Arranque, Ready, ciclos, tray y cierre | Bytes privados, working set, handles y threads por fase. Sin cambio en preferencias o biblioteca. | Repetir tray con ventana visible, minimizar/restaurar y biblioteca grande en la app publicada. |
| Replay y guardado repetido | 5 y 60 s con capturas de escritorio; smoke y pruebas de codec. Validar GOP, timestamps, resoluciones de 720/1080 y fuente nativa, audio AAC y salida reproducible. | Repetir 120 fps, más bitrates y juegos en movimiento. |
| Guardados en contención | SQLite bloqueado con fuente simulada; el estado y la captura progresan mientras un guardado espera. Temporal exclusivo y colisiones probadas. | Disco realmente lleno, fallo del volumen después de sincronizar y rutas de red. |
| GPU | NVIDIA RTX 4070 e Intel UHD Quick Sync, más carga sintética. WGC, fallback, BGRA/NV12 y presupuestos DXGI de NVIDIA. | AMD, Intel Arc, HDR/SDR, memoria gráfica de varios nodos y recuento de objetos vivos bajo un depurador. |
| Ciclo de Windows | Simulación de intención tras suspensión y pruebas normales de recuperación. | Bloqueo, desbloqueo, suspensión física, hibernación, cierre de sesión, cambios de energía/monitor/Hz y pérdida real de dispositivo. |
| Audio y escritorio | Pruebas WASAPI y A/V; cachés de imágenes acotadas y liberación de preview al ocultar. | Desenchufar y reconectar dispositivos. Abrir, cerrar y reproducir cientos de veces, estrés de memoria y análisis de raíces administradas en Debug. |
| 1, 8, 24, 72 horas | Script, informe y capturas de diagnóstico ya preparados. | Toda cualificación de estas duraciones se completará durante partidas reales. |

## Diagnóstico por hipótesis

- **CPU y asignaciones nativas.** Revisa `wpr -status` antes de abrir una sesión propia. Captura `GeneralProfile` o `VirtualAllocation` y detén la sesión con `wpr -stop <ruta.etl>`; analiza el tramo en WPA con PDB de la misma compilación. Los perfiles Heap y algunos escenarios necesitan permisos adicionales y configuración del proceso. Se preparan solo para un ejecutable de prueba, fuera de la sesión de juego. VMMap distingue imágenes, heaps, pilas y memoria mapeada. Process Explorer y Handle atribuyen handles retenidos. [WPR](https://learn.microsoft.com/en-us/windows-hardware/test/wpt/introduction-to-wpr) · [Heap en WPR](https://learn.microsoft.com/en-us/windows-hardware/test/wpt/recording-for-heap-analysis) · [Diagnóstico de fugas](https://learn.microsoft.com/en-us/troubleshoot/windows-server/performance/troubleshoot-application-service-memory-leaks)
- **Gráficos.** Para un motor Debug aislado con Graphics Tools y WinDbg/Visual Studio, activa `OTOMACHI_D3D_DEBUG=1`. Al cerrar la generación se informa lo que Direct3D y DXGI todavía ven. No sumes los presupuestos DXGI a bytes privados. Verifica si el driver conserva recursos internos antes de atribuir una fuga. [D3D11](https://learn.microsoft.com/en-us/windows/win32/api/d3d11sdklayers/nf-d3d11sdklayers-id3d11debug-reportlivedeviceobjects) · [DXGI](https://learn.microsoft.com/en-us/windows/win32/api/dxgidebug/nf-dxgidebug-idxgidebug-reportliveobjects)
- **Heap administrado.** Usa el dashboard de desarrollo, con el mismo escenario de UI y runtime administrado normal, para `dotnet-counters monitor --process-id <PID>`, `dotnet-gcdump collect`, `dotnet-dump collect` y `dotnet-trace collect`. Compara capturas equivalentes antes y después, con `dumpheap -stat` y `gcroot` en el dump de desarrollo. En Native AOT usa proceso/VMMap, símbolos y WPA o depurador nativo; EventPipe requiere habilitación explícita y el heap administrado de AOT no se debe dar por cubierto. [Guía de fugas .NET](https://learn.microsoft.com/en-us/dotnet/core/diagnostics/debug-memory-leak) · [gcdump](https://learn.microsoft.com/en-us/dotnet/core/diagnostics/dotnet-gcdump) · [Native AOT](https://learn.microsoft.com/en-us/dotnet/core/deploying/native-aot/diagnostics)
- **Integridad de clips.** Sobre los clips del harness, usa `ffprobe -v error -show_format -show_streams -of json <clip>` y `ffmpeg -v error -xerror -i <clip> -map 0:v? -map 0:a? -f null -`. Revisa el PTS de presentación, DTS de decodificación, marcas de cuadros clave y cadencia con las pruebas existentes de MP4 real y la señal del [ADR-042](../adr/042-audio-video-sync.md). [FFprobe](https://ffmpeg.org/ffprobe.html)
