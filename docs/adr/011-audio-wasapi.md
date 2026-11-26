# ADR-011: Captura de audio con WASAPI (modo compartido, f32, loopback)

- **Fecha:** 2026-11-23
- **Estado:** Aceptado

## Contexto

M3 necesita audio del sistema (loopback) y del micrófono para acompañar al vídeo en los clips. `otomachi-audio` era un stub. Hay que fijar el modo de captura, el formato de muestra, el origen del reloj y el tratamiento del silencio antes de integrar nada en el engine.

## Decisión

1. **Modo compartido** (`AUDCLNT_SHAREMODE_SHARED`). El modo exclusivo bloquea el audio del usuario y exige formatos que el hardware acepte; no se usa.
2. **Formato de salida siempre `f32` intercalado.**
   - Primero se pide `f32` estéreo 48 kHz con `AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY`.
   - Si el dispositivo lo rechaza, se usa el formato del mix (`GetMixFormat`) y se convierte en CPU. Soportado: float 32, PCM 16 y PCM 32 (incluye 24 bits válidos en contenedor de 32). Otros formatos devuelven `OtomachiError::Unsupported`.
   - El formato real se expone en `AudioCapture::format()`.
3. **Loopback.** `SystemLoopback` abre el endpoint de render por defecto con `AUDCLNT_STREAMFLAGS_LOOPBACK`. `Device(id)` decide el loopback por el flujo de datos del endpoint: render → loopback, capture → captura directa.
4. **Hilo propio con modo evento** (`AUDCLNT_STREAMFLAGS_EVENTCALLBACK`). El hilo espera el evento con timeout de 100 ms para atender `stop()`. Todo el COM se crea y se usa en ese hilo. Los chunks viajan por un canal acotado (512); si el consumidor va lento, se descartan y se registra el número de descartes.
5. **Reloj.** `pts_ns` es la posición QPC que devuelve `IAudioCaptureClient::GetBuffer` para el primer frame del paquete. WASAPI la entrega en unidades de 100 ns; se multiplica por 100. Es el dominio de `QueryPerformanceCounter`, no el reloj del hilo.
6. **Silencio.** El loopback no entrega paquetes mientras el endpoint de render no reproduce nada. El crate no sintetiza silencio. Un hueco en `pts_ns` es la señal para que el consumidor inserte silencio si necesita continuidad.

## Consecuencias

- El crate es Windows-only (`#![cfg(windows)]`). `#![allow(unsafe_code)]` solo en el crate, con `// SAFETY:` en cada bloque `unsafe`.
- `AudioCapture::start(source)` devuelve `(AudioCapture, Receiver<AudioChunk>)` y no retorna hasta que el dispositivo está inicializado, así que los errores de dispositivo llegan en el arranque.
- Un error de dispositivo durante la captura (p. ej. `AUDCLNT_E_DEVICE_INVALIDATED`) termina el hilo; el error sale por `stop()` y el receptor se desconecta. No hay reconexión automática.
- Pendiente (fuera de este ADR): codificación AAC, muxado en el contenedor, sincronización A/V con el vídeo, integración en el engine y audio por proceso.

## Alternativas rechazadas

- **Modo exclusivo:** bloquea el audio del usuario y reduce la compatibilidad de formatos.
- **Polling sin evento:** más uso de CPU y latencia irregular.
- **Reloj propio del hilo (`Instant`):** no está alineado con el reloj que usará el vídeo.
- **Sintetizar silencio por tiempo en este crate:** complica el reloj; se deja la decisión al consumidor, que conoce el muxer.
