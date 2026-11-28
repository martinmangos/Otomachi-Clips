# ADR-032: puerta de calidad del código y límites de tamaño

- **Fecha:** 2026-11-27
- **Estado:** Aceptado e implementado

## Contexto

Había archivos monstruo: `service.rs` (3 585 líneas), `lib.rs` del encoder (2 175), `pipeline.rs` (2 020, con una función de 328 líneas), `mp4.rs` (1 592), `lib.rs` de captura (1 370) y `SettingsPage.xaml.cs` (769, un tipo acoplado a 106 clases). El workspace activaba los grupos de Clippy como avisos, que no bloquean nada.

## Decisión

### Rust (`scripts/check.ps1`, umbrales en `clippy.toml`)

Los lints por defecto y estos son **errores**:

| Lint | Umbral | Por qué |
|---|---|---|
| `too_many_lines` | 100 líneas por función ([valor por defecto](https://github.com/rust-lang/rust-clippy/blob/master/clippy_config/src/conf.rs)) | Funciones que se leen de una vez |
| `cognitive_complexity` | 25 (por defecto) | Ramas y bucles enredados |
| `excessive_nesting` | 5 niveles | Salidas tempranas y funciones pequeñas |
| `too_many_arguments` | 7 (por defecto) | Agrupar parámetros en tipos |
| `undocumented_unsafe_blocks` | — | Cada `unsafe` con su `// SAFETY:` |
| `multiple_unsafe_ops_per_block` | — | Una justificación por operación `unsafe` |
| `allow_attributes_without_reason` | — | Ninguna excepción sin motivo escrito |
| `mod_module_files` | — | Estilo `modulo.rs` + `modulo/` (sin `mod.rs`) |
| `unwrap_used` (solo librerías y binarios) | — | El motor no entra en pánico por una entrada mala; en pruebas se permite |

Los grupos `pedantic`, `nursery` y `cargo` siguen como avisos para el IDE. Están en [`[workspace.lints]`](https://doc.rust-lang.org/cargo/reference/workspaces.html#the-lints-table).

### Tamaño de archivo (`scripts/check-file-sizes.ps1`)

Ni Clippy ni el compilador de C# limitan las líneas de un archivo (Clippy solo mira funciones y `include!` grandes). El script cuenta todas las líneas de los archivos seguidos y nuevos de git: **Rust 500, C# 400, XAML 300, PowerShell 350**. No hay excepciones. Las pruebas van en sus propios archivos (`modulo/tests.rs`); las compartidas entre pruebas de integración, en `tests/support/`.

### C# (`Directory.Build.props`, `.editorconfig`, `CodeMetricsConfig.txt`)

`AnalysisLevel 10.0-recommended` y `EnforceCodeStyleInBuild`, con los avisos como errores. Las [métricas de código](https://learn.microsoft.com/en-us/dotnet/fundamentals/code-analysis/quality-rules/ca1502) vienen desactivadas y se activan: `CA1502` (complejidad ciclomática 15), `CA1505` (mantenibilidad 20) y `CA1506` (acoplamiento: 85 por tipo y 40 por miembro). El límite por tipo deja margen a las páginas XAML, que dependen de muchos controles. En las pruebas se desactiva `CA1707` (nombres con guiones bajos). Cada supresión lleva `SuppressMessage` con su `Justification`.

La CI ejecuta lo mismo: `check.ps1` en el trabajo `check` y los analizadores al compilar en `winui`.

## Estructura resultante

Virtual workspace plano en `crates/` ([estructura de matklad](https://matklad.github.io/2021/08/22/large-rust-workspaces.html)), con módulos por responsabilidad:

- `otomachi-encoder-win`: `ladder`, `inventory`, `adapter`, `encoder/`, `gpu/`, `diagnose/`, `bitstream/`, `color`, `aac/`, `mf`, `settings`, `system`.
- `otomachi-capture-win`: `sources`, `session`, `copy`.
- `otomachi-media`: `mp4` con `mp4/boxes` y `mp4/audio_track`.
- Motor: `service/` (captura, eventos, ventana del replay, generaciones, guardado, archivos de clip, ajustes y su validación, recuperación y dispositivos), `pipeline/` (ritmo, geometría, estadísticas, fuentes, runner y `win/` con el bucle de video, la elección de cuadro, la codificación y el enlace con el audio), `audio/` (mezclador e hilo).
- WinUI: `Pages/SettingsPage` delega en `Pages/Settings/*`; las opciones puras están en `Core/Presentation/SettingsOptions`, con pruebas.

## Consecuencias

- Una función o un archivo que crece rompe la puerta: hay que dividirlo por responsabilidad.
- Bajar un umbral o añadir una excepción es un cambio visible en revisión (`clippy.toml`, el script o una `reason`).
- `AAC` y video comparten los helpers de muestras de Media Foundation (`mf.rs`), en lugar de repetir bloques `unsafe`.
