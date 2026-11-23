# ADR-009: Reinicio del pipeline por fuente y etiquetado por generación

**Estado:** Aceptada (M6)

## Contexto

El dashboard debe poder cambiar la fuente de captura (`monitor:N`, `window:HWND`) y los ajustes de fps/bitrate en caliente. El pipeline real (WGC + H.264) fija su fuente y su encoder al arrancar, y su hilo produce eventos (`Stream`, `Packet`, `Fatal`) a un canal que consume el servicio. Un cambio de fuente requiere parar el hilo actual y arrancar otro, pero:

- el hilo anterior puede tener eventos encolados en el canal cuando se produce el cambio;
- el servicio aplica los eventos bajo su `Mutex`, y el cambio también se hace bajo ese lock;
- un clip no puede mezclar paquetes de dos fuentes o resoluciones.

## Decisión

1. **Trait `CaptureRunner`** (`pipeline.rs`, multiplataforma): `restart(source_id, fps, bitrate)`, `generation()`, `stop()`. El servicio solo conoce el trait; `PipelineRunner` implementa el pipeline WGC en Windows. Así `service.rs` no depende de WGC y la lógica de estado se prueba con un runner falso.
2. **Validación antes de parar:** `PipelineRunner::restart` resuelve y comprueba la fuente antes de detener el hilo actual. Un error deja la captura intacta.
3. **Generación por pipeline:** cada reinicio incrementa `generation`. Los eventos viajan como `(generation, PipelineEvent)` por un único canal.
4. **Descarte en el consumidor:** `forward_events` compara la generación del evento con `capture_generation()` **bajo el lock del servicio**. Como el reinicio también ocurre bajo ese lock, un evento de un pipeline anterior nunca se aplica después de un cambio.
5. **Vaciado del buffer** en cada cambio de fuente o de ajustes.

## Alternativas consideradas

- **Canal por pipeline** con un consumidor por generación: correcto, pero exige abortar tareas y gestionar carreras de cancelación.
- **Barrera con un evento centinela** en el canal: requiere enviar desde dentro del lock, con riesgo de bloqueo si el canal está lleno.
- **Ignorar paquetes hasta el siguiente `Stream`**: falla si el hilo anterior emite `Stream` o `Fatal` después del cambio.

## Consecuencias

- Un `SetSource` o `Reconfigure` en modo real bloquea el servicio durante el `join` del hilo anterior (decenas de ms; el hilo sale en cuanto ve el flag de parada).
- El buffer se vacía en cada reinicio: se pierde el replay previo al cambio.
- Si el nuevo pipeline falla al arrancar, el `Fatal` lleva el estado a `Failed` (terminal). La validación previa reduce este caso, pero no lo elimina.
