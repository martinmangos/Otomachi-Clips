# OtomachiClips — Agent Quick Reference

## Objetivo central
Aplicación nativa de escritorio (Windows) para captura de videojuegos con replay retroactivo: motor en Rust y dashboard WinUI 3 en C#.

## Comandos básicos
```bash
cargo check --workspace --all-targets   # Validar compilación (incluye tests/benches)
cargo test --workspace                  # tests unitarios + integración
.\scripts\check.ps1                     # fmt + clippy de calidad + tamaños de archivo + tests (ADR-032)
.\scripts\check-file-sizes.ps1          # Rust 500, C# 400, XAML 300, PowerShell 350 líneas
.\scripts\bench.ps1 -Profile Smoke      # banco de pruebas; abre una ventana y carga la GPU (benchmarks/README.md)
cargo build --release -p otomachi-engine
cargo run -p otomachi-engine            # Motor + servidor IPC (autostart)
cargo run --release -p otomachi-engine -- --diagnose-encoders  # Rutas de encoder de este equipo (ADR-031)
cd crates/otomachi-common && cargo test # Test por crate
```

En esta máquina Rust puede no estar en el PATH de una terminal ya abierta:

```powershell
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
```

## Dashboard WinUI 3 (`apps/otomachi-winui`, ADR-029)
- `src/OtomachiClips.Core`: protocolo del pipe, biblioteca, preferencias, subida (sin XAML, con pruebas).
- `src/OtomachiClips.App`: XAML, bandeja, aviso y actualizaciones. Native AOT: solo `x:Bind`, JSON con generadores, `LibraryImport`.
- Desde la raíz: `cargo build -p otomachi-engine` y `dotnet run --project apps/otomachi-winui/src/OtomachiClips.App`.
- Desde `apps/otomachi-winui`: `dotnet test --project tests/OtomachiClips.Core.Tests` (41 pruebas; las de contrato usan el motor compilado).
- Instalador (Native AOT + Velopack): `pwsh -File scripts\build-installer.ps1 -Version X.Y.Z`. Verificar AOT y XAML por el código de salida.
- Los contratos de abajo (IPC, `clips.db`) también los usa C#: un cambio exige actualizar ambos lados.
- Textos de la interfaz sin jerga (ADR-034): nada de «motor», «búfer», «bitrate», «códec» ni nombres de encoder fuera de «Información técnica».
- Comprobaciones a mano pendientes: `docs/winui-verificacion.md`. Aislar pruebas de interfaz con `OTOMACHI_PIPE`, `OTOMACHI_DB` y `OTOMACHI_CONFIG`; **el motor no las lee**: arráncalo aparte con `--pipe`, `--config` y `--output-dir`, y abre la app sin el motor a su lado (ADR-050).

## Estructura relevante
- `crates/*/` — Librerías de lógica.
- `apps/otomachi-engine/` — Motor: `service/` (estado, buffer, guardado, ajustes), `server.rs` (IPC), `app.rs` y `app/` (arranque y CLI), `pipeline/` (ritmo, captura y codificación en `pipeline/win/`), `audio/`, `gpu/` (qué GPU graba, ADR-053). Dos ejecutables del mismo código: `otomachi-engine.exe` y `otomachi-engine-gpu.exe`. En un PC con dos GPU, si el proceso arranca en la integrada el primero supervisa y cambia entre ambos; si arranca en la dedicada (la pantalla principal la maneja ella) graba en cualquiera sin reiniciar (ADR-054). Para medir o aislar una prueba, `--no-gpu-switching` y `--capture-adapter`; `--diagnose-gpus` informa de cómo está conectado un equipo.
- `apps/otomachi-winui/` — Dashboard; las voces están en `sounds/`.
- `crates/otomachi-ipc/src/transport.rs` — Named Pipes async (Windows-only).
- `docs/` — Arquitectura, investigación, ADRs, estado.
- `tests/{integration,performance,hardware}/` — Pruebas externas (previstas).
- `tools/` y `benchmarks/` — Carga gráfica, ejecutor y escenarios del banco (ADR-035); nunca van en el instalador.

## Puntos de extensión
- **M1/M2/M3:** Pipeline integrado (WGC + H.264/HEVC/AV1 por Media Foundation —hardware asíncrono con vuelta a software— + WASAPI loopback/micrófono con una pista AAC-LC en MP4). Ruta GPU, ritmo CFR (ADR-026/027/030). Pausa de captura/encode en `Ready`.
- **M10:** instalador y actualizaciones con Velopack (ADR-029), hotkey global (ADR-013), configuración persistente TOML (ADR-014), autoarranque en registro Windows y pausa en `Ready` (ADR-016), bandeja y aviso de clip (ADR-019/024).
- **M7:** encoder por adaptador con prueba de arranque (ADR-031) y detección por PC en un proceso aparte (ADR-033).
- **Pendiente:** firma de código, publicar el primer release, matriz de ADR-031 (AMD, escritorio NVIDIA, Intel Arc, juego real) y pantalla de diagnósticos.

## Contratos que no deben romperse sin versionar
- Serialización Serde de mensajes IPC (`otomachi-ipc`) y framing `[u32 BE][JSON]`.
- Nombres y transiciones de `EngineState` (`as_str()` es parte de la UI).
- Contrato de `ReplayBuffer::append()` y `snapshot()`.
- `Capture` / `Encoder` / `Muxer` traits.
- `ClipMetadata` y el esquema SQLite de `clips.db`.

## Sin código legacy
La app aún no es pública: no se escriben migraciones ni compatibilidad con versiones, nombres o interfaces anteriores. Lo que se sustituye se borra (el historial de git lo conserva).

## Criterios de verificación
- Todo código compila con `cargo check --workspace --all-targets`.
- `scripts/check.ps1` en verde: sin excepciones de lint sin `reason` y sin archivos sobre el límite (ADR-032). Las pruebas van en `modulo/tests.rs`.
- `cargo test --workspace` pasa (incluye Named Pipes reales, registro de Windows, WASAPI y WGC).
- Si cambia C#: `dotnet test` pasa y `build-installer.ps1` termina bien.
- Sin warnings nuevos.
- ADRs actualizados cuando cambia una decisión arquitectónica.
- `docs/STATE.md` reflejando hitos completados.
- CI (`.github/workflows/ci.yml`): `check` ejecuta `scripts/check.ps1`; `winui` compila el motor, pasa las pruebas de C# y genera el instalador. Los tests de hardware real se saltan solos si falta el dispositivo.
- Los tests que crean encoders de Media Foundation corren de uno en uno (`serial_media_test`): varios a la vez cierran el proceso dentro del driver de Intel.
- Los MFT de hardware esperan 25 ms entre el fin del stream y su liberación (ADR-031 §9): no lo quites ni lo limites a un fabricante.
- Soporte de hardware: nunca se asume por otra GPU ni se escriben reglas por modelo. Lo detecta el sondeo en cada PC (ADR-033); como evidencia, pide el informe de `--diagnose-encoders`.
- `flip_source` hace parpadear toda la pantalla salvo en modo `irregular`: avisar antes de usarlo.

## Rendimiento y propiedad de recursos
- Captura, audio, GPU, IPC, replay y exportación preservan los contratos de tiempo, calidad e integridad. El replay es comprimido en RAM. Cualquier sobrecarga que afecte una solicitud debe ser visible.
- Toda cola, caché o colección persistente documenta su límite y política de saturación. Cada tarea, hilo, timer, suscripción y recurso nativo identifica a su propietario y su cierre en éxito, error y cancelación.
- Los cambios de recursos llevan una prueba de regresión aplicable y evidencia de rendimiento en condiciones comparables. Una fuga reproducida o corrupción bloquea el release. No se usan reinicios periódicos, GC forzado ni recorte del working set como solución.
- Conserva resolución, FPS, bitrate, audio y duración configurados. Mantén dependencias de producción estables. Declara únicamente las combinaciones de hardware, rutas y duraciones que verificaste.
- Consulta [ADR-055](docs/adr/055-replay-ownership-and-safe-export.md), [ADR-056](docs/adr/056-windows-resource-lifetime.md) y [ADR-057](docs/adr/057-reliability-evidence-and-gates.md).

## Limitaciones conocidas
- Pipeline real por defecto (WGC + H.264 por MFT); `--simulated` usa el ticker. Clips `.mp4` (+ `.clip` v2).
- `otomachi-audio` captura WASAPI loopback y muxea a AAC en MP4; pendiente audio por proceso y reconexión de endpoint al desenchufar.
- Sin fallback DXGI Desktop Duplication.

## Documentos detallados
- `README.md` — inicio rápido.
- `docs/ARCHITECTURE.md` — procesos, protocolo, estado y contratos.
- `docs/STATE.md` — estado e hitos.
- `docs/research/technology-assessment.md` — evaluación de tecnologías.
- `docs/adr/` — decisiones con contexto y alternativas.
- `docs/testing/` — metodología de pruebas.

## Reparto de modelos
- **Opus 5.5** → Arquitectura, planificación, orquestación y problemas complejos.
- **Sonnet 5.5** → Implementación, refactorización y pruebas.
- **Haiku 5.5** → Exploración del repositorio, lectura de archivos y búsqueda de contexto.
