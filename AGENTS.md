# OtomachiClips — Agent Quick Reference

## Reparto de modelos
- **Opus 5.5** → Arquitectura, planificación, orquestación y problemas complejos.
- **Sonnet 5.5** → Implementación, refactorización y pruebas.
- **Haiku 5.5** → Exploración del repositorio, lectura de archivos y búsqueda de contexto.

## Objetivo central
Aplicación nativa de escritorio (Windows) para captura de videojuegos con replay retroactivo, escrita en Rust.

## Comandos básicos
```bash
cargo check --workspace --all-targets   # Validar compilación (incluye tests/benches)
cargo test --workspace                  # 403 tests unitarios + integración
.\scripts\check.ps1                     # fmt + clippy (lints por defecto como error) + tests
cargo build --release -p otomachi-engine
cargo run -p otomachi-engine            # Motor + servidor IPC (autostart)
dotnet run --project apps/otomachi-winui/src/OtomachiClips.App   # Dashboard WinUI 3
cd crates/otomachi-common && cargo test # Test por crate
```

En esta máquina Rust no está en PATH por defecto:

```powershell
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
```

## Dashboard WinUI 3 (`apps/otomachi-winui`, ADR-029)
- `src/OtomachiClips.Core`: protocolo del pipe, biblioteca, preferencias, subida (sin XAML, con pruebas).
- `src/OtomachiClips.App`: XAML, bandeja y aviso. Native AOT: solo `x:Bind`, JSON con generadores, `LibraryImport`.
- Compilar: `dotnet build src/OtomachiClips.App`; pruebas: `dotnet test --project tests/OtomachiClips.Core.Tests`.
- Verificar AOT con `dotnet publish` (necesita `vswhere.exe` en el PATH) y arrancar el resultado.
- Los contratos de abajo (IPC, `clips.db`) también los usa C#: un cambio exige actualizar ambos lados.
- Estado: `docs/winui-parity.md`. Aislar pruebas de interfaz con `OTOMACHI_PIPE`, `OTOMACHI_DB` y `OTOMACHI_CONFIG`.

## Estructura relevante
- `crates/*/` — Librerías de lógica.
- `apps/otomachi-engine/` — Motor: `service.rs` (estado/buffer/guardado), `server.rs` (IPC), `main.rs` (CLI/ticker).
- `apps/otomachi-winui/` — Dashboard WinUI 3 (C#, Native AOT): `src/OtomachiClips.App` (XAML, bandeja, aviso) y `src/OtomachiClips.Core` (IPC, preferencias, biblioteca).
- `crates/otomachi-ipc/src/transport.rs` — Named Pipes async (Windows-only).
- `docs/` — Arquitectura, investigación, ADRs, estado.
- `tests/{integration,performance,hardware}/` — Pruebas externas (previstas).

## Puntos de extensión
- **M1/M2/M3:** Pipeline integrado (WGC + H.264/HEVC/AV1 por Media Foundation —hardware asíncrono con vuelta a software— + WASAPI loopback/micrófono con una pista AAC-LC en MP4). Pausa de captura/encode en `Ready`.
- **M10:** instalador Velopack (ADR-029, `scripts/build-winui-installer.ps1`), hotkey global (ADR-013), configuración persistente TOML (ADR-014), autoarranque en registro Windows y pausa en `Ready` (ADR-016), bandeja y aviso de clip (ADR-019/024).
- **Pendiente:** firma de código, verificar AMD/Intel/AV1, miniaturas y pantalla de diagnósticos.

## Contratos que no deben romperse sin versionar
- Serialización Serde de mensajes IPC (`otomachi-ipc`) y framing `[u32 BE][JSON]`.
- Nombres y transiciones de `EngineState` (`as_str()` es parte de la UI).
- Contrato de `ReplayBuffer::append()` y `snapshot()`.
- `Capture` / `Encoder` / `Muxer` traits.
- `ClipMetadata` y el esquema SQLite de `clips.db`.

## Criterios de verificación
- Todo código compila con `cargo check --workspace --all-targets`.
- `cargo test --workspace` pasa (403 tests; incluye Named Pipes reales, registro de Windows, WASAPI y WGC).
- Sin warnings nuevos.
- ADRs actualizados cuando cambia una decisión arquitectónica.
- `docs/STATE.md` reflejando hitos completados.
- CI (`.github/workflows/ci.yml`) ejecuta `scripts/check.ps1` en `windows-latest`; los tests de hardware real se saltan solos si falta el dispositivo.

## Limitaciones conocidas
- Pipeline real por defecto (WGC + H.264 por MFT con fallback software); `--simulated` usa el ticker. Clips `.mp4` (+ `.clip` v2).
- `otomachi-audio` captura WASAPI loopback y muxea a AAC en MP4; pendiente audio por proceso y reconexión de endpoint al desenchufar.
- DXGI Desktop Duplication solo para monitores en Windows 10 (sin `IsBorderRequired`) o con `OTOMACHI_CAPTURE_BACKEND=dxgi` (ADR-031).

## Documentos detallados
- `README.md` — inicio rápido.
- `CONTINUAR_WINDOWS.md` — guía de continuación y checklist.
- `docs/ARCHITECTURE.md` — procesos, protocolo, estado y contratos.
- `docs/STATE.md` — estado e hitos.
- `docs/research/technology-assessment.md` — evaluación de tecnologías.
- `docs/adr/` — decisiones con contexto y alternativas.
- `docs/testing/` — metodología de pruebas.
