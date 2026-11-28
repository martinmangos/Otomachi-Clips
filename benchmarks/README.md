# Banco de pruebas

Mide cuánto cuesta grabar y comprueba que los clips salgan bien. Decisiones, definiciones y límites en [ADR-035](../docs/adr/035-benchmark-harness-and-frame-pacing.md). Para medir un juego real, ver [docs/PERFORMANCE.md](../docs/PERFORMANCE.md).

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

## Resultados

Cada ejecución escribe en su carpeta (`target\bench\<fecha>-<perfil>` con `bench.ps1`) `results.json` (datos completos: equipo, commit, escenario, cada prueba) y `report.md` (tablas), y los actualiza tras cada prueba. Los clips se borran tras validarlos; `--keep-clips` los conserva. No se versionan resultados ni clips.

Código de salida: 0 correcto; 1 falló alguna prueba o clip; 2 no se pudo ejecutar.

## Escenarios

Están en `scenarios/` y forman parte de la comparación: cambiar uno invalida la comparación con ejecuciones anteriores.
