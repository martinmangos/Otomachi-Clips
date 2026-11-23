# ClipCore — Agent Quick Reference

## Objetivo central
Aplicación nativa de escritorio (Windows) para captura de videojuegos con replay retroactivo, escrita en Rust.

## Comandos básicos
```bash
cargo check --workspace        # Validar compilación
cargo test --workspace         # Ejecutar tests unitarios + integration
cargo build --release          # Build optimizado
cd crates/clipcore-common && cargo test  # Test por crate
```

## Estructura relevante
- `crates/*/` — Librerías de lógica.
- `apps/clipcore-engine/` — Proceso de captura (M1–M5).
- `apps/clipcore-desktop/` — UI + biblioteca (M6, M9).
- `docs/` — Arquitectura, investigación, ADRs, estado.
- `tests/{integration,performance,hardware}/` — Pruebas.

## Contratos que no deben romperse sin versionar
- Serde serialización de mensajes IPC (`clipcore-ipc`).
- Firma pública de `EngineState` transiciones (estado máquina).
- Contrato de `ReplayBuffer::append()` y `snapshot()`.

## Criterios de verificación
- Todo código compilado con `cargo check --workspace`.
- Tests pasan en CI antes de merge.
- ADRs actualizados cuando cambia una decisión arquitectónica.
- `docs/STATE.md` reflejando hitos completados.

## Documentos detallados
- `docs/ARCHITECTURE.md` — Diagramas y contratos.
- `docs/research/technology-assessment.md` — Evaluación de tecnologías.
- `docs/adr/` — Decisiones con contexto y alternativas.
- `docs/testing/` — Metodología de pruebas.
