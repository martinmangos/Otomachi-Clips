# ClipCore — Agent Quick Reference

## Objetivo central
Aplicación nativa de escritorio (Windows) para captura de videojuegos con replay retroactivo, escrita en Rust.

## Comandos básicos
```bash
cargo check --workspace --all-targets   # Validar compilación (incluye tests/benches)
cargo test --workspace                  # 163 tests unitarios + integración
cargo build --release -p clipcore-engine -p clipcore-desktop
cargo run -p clipcore-engine            # Motor + servidor IPC (autostart)
cargo run -p clipcore-desktop           # Dashboard Tauri 2
cd crates/clipcore-common && cargo test # Test por crate
```

En esta máquina Rust no está en PATH por defecto:

```powershell
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
```

## Estructura relevante
- `crates/*/` — Librerías de lógica.
- `apps/clipcore-engine/` — Motor: `service.rs` (estado/buffer/guardado), `server.rs` (IPC), `main.rs` (CLI/ticker).
- `apps/clipcore-desktop/` — Dashboard Tauri 2: `src/main.rs` (comandos), `ui/` (HTML/CSS/JS).
- `crates/clipcore-ipc/src/transport.rs` — Named Pipes async (Windows-only).
- `docs/` — Arquitectura, investigación, ADRs, estado.
- `tests/{integration,performance,hardware}/` — Pruebas externas (previstas).

## Puntos de extensión
- **M1:** reemplazar `EngineService::record_tick()` por captura WGC real (`clipcore-capture-win`).
- **M2:** sustituir paquetes simulados por H.264 de Media Foundation (`clipcore-encoder-win`).
- **M3:** añadir WASAPI (`clipcore-audio`).
- **M10:** hotkey global, instalador, configuración persistente y muxer MP4.

## Contratos que no deben romperse sin versionar
- Serialización Serde de mensajes IPC (`clipcore-ipc`) y framing `[u32 BE][JSON]`.
- Nombres y transiciones de `EngineState` (`as_str()` es parte de la UI).
- Contrato de `ReplayBuffer::append()` y `snapshot()`.
- `Capture` / `Encoder` / `Muxer` traits.
- `ClipMetadata` y el esquema SQLite de `clips.db`.

## Criterios de verificación
- Todo código compila con `cargo check --workspace --all-targets`.
- `cargo test --workspace` pasa (163 tests; incluye Named Pipes reales).
- Sin warnings nuevos.
- ADRs actualizados cuando cambia una decisión arquitectónica.
- `docs/STATE.md` reflejando hitos completados.

## Limitaciones conocidas
- Pipeline real por defecto (WGC + H.264 por MFT *software*); `--simulated` usa el ticker. Clips en `.clip` v2 + `.h264`, no MP4.
- `clipcore-audio` es un stub; encoder hardware async pendiente.
- El hotkey `Ctrl+Shift+F9` solo funciona con el dashboard enfocado.
- El motor usa `EngineConfig::default()`; no lee configuración de disco.

## Documentos detallados
- `README.md` — inicio rápido.
- `CONTINUAR_WINDOWS.md` — guía de continuación y checklist.
- `docs/ARCHITECTURE.md` — procesos, protocolo, estado y contratos.
- `docs/STATE.md` — estado e hitos.
- `docs/research/technology-assessment.md` — evaluación de tecnologías.
- `docs/adr/` — decisiones con contexto y alternativas.
- `docs/testing/` — metodología de pruebas.
