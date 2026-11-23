# ClipCore — Project State

**Última actualización:** 2026-11-22

| Hit | Estado | Notas |
|-----|--------|-------|
| M0 — Investigación y arquitectura | ✅ Completo | Workspace creado, docs generadas, workspace Cargo.toml configurado |
| M1 — Captura real de video | ⬜ Pendiente | Requiere Windows + GPU |
| M2 — Codificación H.264 | ⬜ Pendiente | |
| M3 — Audio WASAPI | ⬜ Pendiente | |
| M4 — Replay buffer | ⬜ Pendiente | |
| M5 — Engine persistente e IPC | ⬜ Pendiente | |
| M6 — UI GPUI | ⬜ Pendiente | |
| M7 — Compatibilidad multi-GPU | ⬜ Pendiente | |
| M8 — Performance Governor | ⬜ Pendiente | |
| M9 — Biblioteca y almacenamiento robusto | ⬜ Pendiente | |
| M10 — Calidad de producto | ⬜ Pendiente | |

## Archivos relevantes creados en esta sesión
- `Cargo.toml` (workspace root)
- `docs/research/technology-assessment.md`
- `docs/ARCHITECTURE.md`
- `docs/STATE.md`

## Pruebas ejecutadas
- ✅ Rust 1.100.0, cargo 1.100.0 instalados (CachyOS Linux x86_64)
- ⬜ `cargo check` en workspace → pendiente de crear crates
- ⬜ Tests unitarios → pendientes

## Bloqueos actuales
- No hay GPU real de Windows disponible para validar captura/WGC/Media Foundation.
- GPUI pre-1.0: validación de compilación y DPI pendiente en Windows.

## Decisiones registradas
- **ADR-001:** Backend de codificación inicial = Media Foundation (unificado); NVENC/AMF/VPL como backends opcionales.
- **ADR-002:** Captura principal = Windows Graphics Capture; fallback = DXGI Desktop Duplication.
- **ADR-003:** UI candidata = GPUI; fallback = Tauri 2 si GPUI muestra riesgos inaceptables.
- **ADR-004:** Persistencia de metadatos = SQLite; configuración usuario = TOML.
- **ADR-005:** IPC = Named Pipes + Serde, protocolo versionado.

## Próxima acción concreta
Crear el crate `clipcore-common` con tipos base (EngineState, CaptureSource, EncoderCapabilities, Error types) y ejecutar `cargo check`.
