# ClipCore — Project State

**Última actualización:** 2026-11-22

| Hit | Estado | Notas |
|-----|--------|-------|
| M0 — Investigación y arquitectura | ✅ Completo | Workspace creado, docs generadas, workspace Cargo.toml configurado |
| M1 — Captura real de video | ⬜ Pendiente | Requiere Windows + GPU |
| M2 — Codificación H.264 | ⬜ Pendiente | |
| M3 — Audio WASAPI | ⬜ Pendiente | |
| M4 — Replay buffer | ✅ Completo | Circular compressed buffer, temporal index (Timestamp), eviction policies (FIFO/Age), snapshot/export logic, 11 unit tests |
| M5 — Engine persistente e IPC | ⬜ Pendiente | |
| M6 — UI GPUI | ⬜ Pendiente | |
| M7 — Compatibilidad multi-GPU | ⬜ Pendiente | |
| M8 — Performance Governor | ⬜ Pendiente | |
| M9 — Biblioteca y almacenamiento robusto | ⬜ Pendiente | |
| M10 — Calidad de producto | ⬜ Pendiente | |

## Archivos relevantes creados en esta sesión
- `Cargo.toml` (workspace root, edition 2024)
- `docs/research/technology-assessment.md`
- `docs/ARCHITECTURE.md`
- `docs/STATE.md`
- `docs/adr/001-encoding-backend.md`
- `crates/clipcore-common/src/{lib,state,config,capture,encoder,error}.rs` — tipos base compilados con éxito

## Pruebas ejecutadas
- ✅ Rust 1.100.0, cargo 1.100.0 instalados (CachyOS Linux x86_64)
- ✅ `cargo check -p clipcore-common` → compila sin errores
- ✅ `cargo test -p clipcore-common` → 32 tests pasan (state transitions, labels, config validation, encoder caps, Serde round-trip)
- ✅ `cargo test -p clipcore-replay` → 11 tests pasan (buffer ops, eviction FIFO/Age, snapshot/export, packet size limits)

## Bloqueos actuales
- No hay GPU real de Windows disponible para validar captura/WGC/Media Foundation.
- `windows-future` 0.2.1 tiene un bug conocido con `IMarshal` que afecta crates dependientes de `windows`. Se trabaja en workaround.
- GPUI pre-1.0: validación de compilación y DPI pendiente en Windows.

## Decisiones registradas
- **ADR-001:** Backend de codificación inicial = Media Foundation (unificado); NVENC/AMF/VPL como backends opcionales.
- **ADR-002:** Captura principal = Windows Graphics Capture; fallback = DXGI Desktop Duplication.
- **ADR-003:** UI candidata = GPUI; fallback = Tauri 2 si GPUI muestra riesgos inaceptables.
- **ADR-004:** Persistencia de metadatos = SQLite; configuración usuario = TOML.
- **ADR-005:** IPC = Named Pipes + Serde, protocolo versionado.

## Próxima acción concreta
Implementar `crates/clipcore-ipc/src/lib.rs` — protocolo de mensajes tipados (GetEngineStatus, StartReplay, SaveReplay), Serde serialization y Named Pipe framing.
