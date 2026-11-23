# ADR-012: Audio AAC-LC en los clips MP4 (loopback del sistema, pista `soun`)

- **Fecha:** 2026-11-23
- **Estado:** Aceptado

## Contexto

ADR-011 dejó la captura WASAPI en loopback lista, pero los clips `.mp4` no tenían audio. Para M3 hace falta:

1. Codificar el audio capturado a AAC-LC.
2. Añadir una segunda pista al muxer MP4 propio (ADR-010).
3. Mantener el audio alineado con el vídeo del pipeline CFR (ADR-008) y con la ventana de recorte.

Restricciones que vienen de decisiones previas:

- El muxer es propio y escribe en una pasada (ADR-010): el `moov` se escribe al final y los chunks de cada pista deben ser contiguos en `mdat`.
- Todos los timestamps del pipeline están en nanosegundos (ADR-008). El vídeo tiene origen en su primer frame (CFR, `CfrClock`).
- WASAPI loopback no entrega paquetes mientras el endpoint no reproduce nada (ADR-011).

## Decisión

1. **Encoder AAC en Media Foundation** (`clipcore-encoder-win::AacEncoder`, módulo `aac.rs`). Usa el MFT "AAC Encoder" (MFT síncrono, `MFTEnumEx` con `MFT_CATEGORY_AUDIO_ENCODER`).
   - Entrada: PCM f32 si el MFT lo acepta; si no, PCM i16 (conversión con clamp). Se prueba float primero.
   - Salida: AAC-LC crudo (sin ADTS, `MF_MT_AAC_PAYLOAD_TYPE = 0`), 160 kbit/s, una trama por 1024 muestras.
   - El MFT no se usa para los timestamps: la trama `k` empieza en `base + k·1024` muestras, donde `base` es el `pts_ns` de la primera llamada. El llamante debe entregar entrada contigua.
   - AudioSpecificConfig: `MF_MT_USER_DATA` del tipo de salida negociado, sin el prefijo fijo de 12 bytes de HEAACWAVEINFO. Si el blob no existe, se construye el ASC de AAC-LC (`aac_lc_asc`). Para 48 kHz estéreo es `0x11 0x90`.
2. **Tipo compartido** `EncodedAudioPacket { pts_ns, duration, data }` en `clipcore-encoder` (crate de contratos, igual que `EncodedPacket`, ADR-008).
3. **Pista de audio en `Mp4Writer`** (aditiva):
   - `add_audio_track(AudioTrackConfig)` antes de la primera muestra de vídeo; `write_audio_sample(data, pts_ns, duration)`.
   - Pista `soun` con `smhd`, `mp4a` + `esds` (ASC), `mdhd` con timescale = sample rate, sin `stss` (todas las tramas AAC son sync). `mvhd.next_track_ID = 3`.
   - **Intercalado por GOP:** el audio se acumula en memoria y se escribe como un único chunk justo antes del siguiente keyframe de vídeo (y en `finish`). Así cada chunk de vídeo sigue contiguo y va seguido del audio de su mismo intervalo.
   - **Origen común:** el timeline del MP4 empieza en la primera muestra de vídeo. El audio debe tener `pts >= origen` y se escribe después de la primera muestra de vídeo.
   - Sin audio, el MP4 es byte a byte igual al de antes (los tests de `mp4.rs` siguen pasando sin cambios).
4. **Origen común en el engine** (ver `ARCHITECTURE.md`, "Timestamps"):
   - El instante del primer frame de vídeo (`Instant` de WGC) se convierte al reloj QPC de los chunks de audio: `qpc_now − edad_del_frame`. El dominio de QPC lo expone `clipcore_audio::qpc_now_ns()`.
   - El hilo de audio espera a que el origen exista, así no pierde chunks anteriores (quedan en el canal) y se recortan los que son anteriores al origen.
5. **Silencio y huecos** (`apps/clipcore-engine/src/audio.rs::AudioTimeline`, puro y testeado):
   - Un bloque que llega más de **un frame AAC (1024 muestras, ~21 ms)** después de la posición del timeline recibe silencio por la diferencia.
   - Un bloque que llega como mucho un frame tarde se acepta; el retraso acumulado se corrige con silencio cuando supera un frame, así que el desfase queda acotado.
   - Un bloque que empieza antes de la posición se recorta por el solapamiento (el audio nunca se adelanta al vídeo).
   - Mientras el loopback no entrega nada (timeout de 50 ms), el timeline se rellena con silencio hasta `ahora − 50 ms`. Así una salida silenciosa sigue dando una pista de audio continua y el margen cubre chunks tardíos.
6. **Eventos por el canal existente** con la generación del pipeline: `PipelineEvent::AudioStream(AudioStreamInfo)` (una vez, antes del primero) y `PipelineEvent::Audio(EncodedAudioPacket)`. El hilo de audio es propio del pipeline: nace y muere con la generación (se une al final de `run`). Un cambio de fuente, fps o bitrate reinicia audio y vídeo juntos.
7. **Buffer de audio paralelo** en `EngineService` (`ReplayBuffer` de tramas AAC, capacidad `duración × 50 + 64`). El recorte del clip es **por pts**, no por hora de llegada: se toman las tramas con `pts ∈ [pts primer keyframe, pts último + duración)`. El `.clip` no cambia (sigue siendo solo vídeo).
8. **Fallos no fatales:** si el dispositivo o el encoder AAC no arrancan, se registra un `warn` y los clips son solo vídeo. `--no-audio` deshabilita la captura.

## Consecuencias

- Latencia de audio: el encoder AAC añade un frame de retardo de decodificación (~21 ms) sin compensar (no hay `edts`). Medido: desfase A/V < 15 ms en los tests reales.
- Si el audio se corta a mitad de un clip (dispositivo invalidado), la pista termina antes que el vídeo. No hay reconexión automática (ADR-011).
- Con el sistema en silencio, el timeline se rellena con silencio cada 50 ms y ese AAC de silencio se codifica en tiempo real. El coste de CPU de esa ruta no está medido.
- El muxer exige que el audio se escriba con `pts` no decrecientes. El engine entrega las dos pistas fusionadas por pts (vídeo primero en empates).
- El `.clip` no guarda audio: es el formato de referencia de paquetes de vídeo (ADR-010).
- Pendiente: audio por proceso, micrófono como pista independiente, reconexión del dispositivo, `edts` para eliminar el retardo del encoder.

## Alternativas rechazadas

- **Sink writer de Media Foundation para el MP4:** acopla el muxer a COM y oculta la tabla de muestras (mismo motivo que ADR-010).
- **Timestamps del MFT de audio:** el MFT no es fiable para este contrato; la numeración por muestras da timestamps exactos y contiguos.
- **Escribir el audio en cuanto llega, intercalado por muestra:** rompe la contigüidad de los chunks de vídeo, que el muxer necesita.
- **Recortar el audio por hora de llegada:** los chunks de WASAPI y el silencio de relleno llegan en ráfagas; el pts es la única referencia exacta.
- **Pedir silencio a WASAPI en vez de rellenarlo:** el loopback no entrega silencio cuando no hay reproducción (ADR-011).
