# Pruebas de rendimiento

- `flip_source` (ADR-027): ventana D3D11 topmost a pantalla completa que cambia de color en cada Present, para medir la captura a 60/120 fps con una fuente fiable. Código en `crates/clipcore-capture-win/examples/flip_source.rs`.
  Ejecutar: `cargo run --release -p clipcore-capture-win --example flip_source -- 600` (segundos; por defecto 600). Con la fuente abierta, lanzar el engine con `--config` y `--pipe` propios y leer las líneas `pipeline stats` de su `logs/engine.log`.
