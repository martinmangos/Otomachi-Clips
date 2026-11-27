# ADR-014: Configuración persistente del engine en TOML

- **Fecha:** 2026-11-23
- **Estado:** Aceptado

## Contexto

El engine arrancaba siempre con `EngineConfig::default()`. Los cambios hechos desde el dashboard por IPC (`Reconfigure` de fps/bitrate y `SetSource` de fuente) se perdían al reiniciar el proceso. M10 exige configuración persistente. `EngineConfig` ya era `Serialize`/`Deserialize`, pero no existía ruta de carga ni de guardado.

## Decisión

1. **Formato y ubicación.** TOML (crate `toml` 0.9) en `%APPDATA%\OtomachiClips\config.toml`. La ruta por defecto la calcula `otomachi_storage::default_config_path()`. El engine acepta `--config <PATH>` para usar otro archivo.

2. **Prioridad.** `--config` > archivo > valores por defecto. Para `--output-dir` y `--source`, la CLI es un override de la sesión. Hay un matiz: el archivo guarda el estado activo del engine (fps, bitrate y fuente). Si se arranca con `--source X` y después se cambia el fps por IPC, `X` queda como fuente por defecto en el siguiente guardado. `output_dir` del archivo nunca lo escribe la CLI.

3. **Modelo.**
   - `#[serde(default)]` a nivel de struct: los campos omitidos toman el valor de `Default`.
   - `performance_governor` es `#[serde(skip)]`: es estado de ejecución y no se persiste (campo eliminado el 2026-11-27: el governor no tenía efecto).
   - Campos aditivos: `capture_source_id` (`"monitor:0"`), `audio_enabled` (`true`) y `output_dir` (`Option<PathBuf>`, `None` = `%USERPROFILE%\Videos\OtomachiClips`). Los campos existentes no se renombran.
   - `validate()` también exige una fuente no vacía.

4. **Carga.** `EngineConfig::load_or_default(path)` devuelve `(config, LoadOutcome)`:
   - Archivo ausente: `Missing`, valores por defecto, no se crea ningún archivo.
   - Archivo válido: `Loaded`.
   - Archivo corrupto (TOML, UTF-8 o `validate()`): se renombra a `config.toml.bak`, valores por defecto y `Recovered { backup, reason }`. El engine registra un WARN.
   - Error de lectura o de renombrado: `Err`. El engine arranca con valores por defecto y **desactiva el guardado**, para no sobrescribir un archivo que no pudo leer.

5. **Guardado.** Solo tras una respuesta OK de `Reconfigure` o `SetSource` (`server.rs` llama a `EngineService::persist_config()`). La escritura es atómica: se escribe en `config.toml.tmp`, se hace `sync_all` y se renombra sobre el destino. Si algo falla se borra el temporal y el archivo anterior queda intacto. `save()` valida antes de escribir, así que nunca se guarda una config que el siguiente arranque descartaría. Un fallo al guardar es un WARN y no afecta a la respuesta IPC.

6. **Contrato IPC intacto.** No se añaden mensajes ni campos IPC. El dashboard muestra la ruta a través de `connection_info`, un DTO local de Tauri. Si el engine arranca con `--config`, el dashboard necesita `OTOMACHI_CONFIG` con la misma ruta.

7. **Audio.** `audio_enabled` se persiste, pero el engine aún no lo consume. Se conectará con la integración de audio (M3).

## Consecuencias

- El archivo refleja lo que el engine ejecuta. Los comentarios escritos a mano se pierden en el siguiente guardado, porque el archivo se reescribe completo.
- Editar el TOML con el engine en marcha no tiene efecto inmediato: no hay recarga en caliente, y el siguiente guardado IPC sobrescribe los cambios manuales.
- Con dos engines apuntando al mismo archivo, gana la última escritura. No hay bloqueo entre procesos.
- Los cambios de fps, bitrate y fuente siguen vaciando el buffer (ADR-009); persistirlos no cambia ese comportamiento.

## Alternativas rechazadas

- **JSON:** más incómodo de editar a mano.
- **Registro de Windows:** opaco, difícil de inspeccionar, respaldar o copiar.
- **Escribir los valores por defecto en el primer arranque:** efecto colateral innecesario; el archivo se crea en el primer cambio.
- **Recarga en caliente del archivo:** fuera de alcance; obliga a reconciliar cambios con el estado en ejecución.
- **Que el dashboard escriba la config:** el motor es dueño de su configuración (ADR-007). El dashboard solo lee la ruta.
