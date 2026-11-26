# ADR-007: Transporte IPC = Named Pipes + JSON length-prefixed

- **Fecha:** 2026-11-23
- **Estado:** Aceptado

## Contexto

El motor (`otomachi-engine`) y el dashboard (`otomachi-desktop`) son procesos separados. El motor debe seguir capturando aunque la UI se cierre, y la UI necesita consultar estado y enviar comandos con baja latencia. El protocolo ya estaba definido como mensajes Serde, pero faltaba elegir el transporte.

## Opciones consideradas

| Opción | Pros | Contras |
|--------|------|---------|
| Named Pipes de Windows (Tokio) | Nativo, sin puertos, ACL por usuario, bajo overhead, API async en Tokio | Solo Windows; requiere framing propio |
| TCP en localhost | Multiplataforma, fácil de depurar | Puertos, firewall, colisiones, cualquier proceso local puede conectar |
| gRPC / tonic | Esquema y codegen, streaming | Dependencias pesadas, overkill para comandos de control |
| Memoria compartida | Latencia mínima, ideal para frames | Complejidad de sincronización y ciclo de vida; innecesario para el plano de control |

## Decisión

Usar **Named Pipes de Windows** mediante `tokio::net::windows::named_pipe`, con frames:

```
[4 bytes big-endian: longitud][JSON UTF-8]
```

- Pipe por defecto: `\\.\pipe\otomachi-engine`.
- Límite de frame: 16 MiB (`MAX_FRAME_LEN`).
- Servidor con instancias exclusivas (`first_pipe_instance`) y una tarea por conexión.
- Conexiones persistentes en el servidor; el cliente usa `one_shot()` para peticiones puntuales.
- `MessageType::ErrorResponse { message }` reporta errores de dominio sin romper la conexión.

## Consecuencias

- No hay puertos ni configuración de firewall.
- El transporte queda aislado en `otomachi-ipc::transport` y es Windows-only; el resto del workspace sigue compilando en otras plataformas.
- JSON es suficiente para mensajes de control (estado, configuración, guardar clip); los frames de video nunca cruzan el pipe.
- El framing y el límite de tamaño evitan lecturas ilimitadas ante headers corruptos.
- Si en el futuro se necesita streaming de video entre procesos, se evaluará memoria compartida o un pipe dedicado, no este canal de control.

## Alternativas rechazadas

- **TCP localhost** → superficie de exposición y gestión de puertos innecesarias.
- **gRPC** → complejidad y dependencias desproporcionadas para siete comandos.
- **Memoria compartida** → el plano de control no lo necesita; se reserva para un posible pipeline de frames.
