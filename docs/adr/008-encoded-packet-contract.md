# ADR-008: Contrato de salida del encoder = `EncodedPacket` con PTS en nanosegundos

- **Fecha:** 2026-11-23
- **Estado:** Aceptado

## Contexto

Para M2 (H.264 con Media Foundation) el encoder tiene que producir paquetes que el `ReplayBuffer` y el muxer MP4 puedan usar. El trait actual tiene esta forma:

```rust
async fn encode_frame(&mut self, frame: CapturedFrame) -> Result<Vec<u8>, OtomachiError>;
async fn flush(&mut self) -> Result<Vec<Vec<u8>>, OtomachiError>;
```

Tiene tres carencias:

- Devuelve bytes sin PTS, duración ni flag de keyframe, y `CompressedPacket` necesita esos datos.
- Supone 1 frame → 1 paquete. Un MFT puede devolver 0..N salidas por entrada (latencia o B-frames).
- No expone la configuración del codec (SPS/PPS, `MF_MT_MPEG_SEQUENCE_HEADER`), y el muxer MP4 la necesita.

Además, la base de tiempo de `CompressedPacket::pts` es ambigua: el doc dice "encoder timebase", pero `ReplayBuffer::snapshot()` suma `duration.as_nanos()` al PTS, así que en la práctica asume nanosegundos.

## Decisión

1. **No se modifica el trait `Encoder` existente.** Es un contrato estable según `AGENTS.md`.
2. Se añade en `otomachi-encoder`, como API aditiva:

   ```rust
   pub struct EncodedPacket {
       pub pts_ns: i64,
       pub duration: Duration,
       pub data: Vec<u8>,        // Annex-B H.264
       pub is_keyframe: bool,
   }

   #[async_trait]
   pub trait VideoEncoder: Send {
       async fn encode(&mut self, frame: CapturedFrame) -> Result<Vec<EncodedPacket>, OtomachiError>;
       async fn drain(&mut self) -> Result<Vec<EncodedPacket>, OtomachiError>;
       fn codec_config(&self) -> Option<&[u8]>; // SPS/PPS, si está disponible
   }
   ```

3. **Base de tiempo única: nanosegundos** en todo el pipeline (`FrameMeta::pts`, `EncodedPacket::pts_ns`, `CompressedPacket::pts`). La conversión a las unidades de 100 ns de Media Foundation (`hnsSampleTime`) se hace solo dentro de `otomachi-encoder-win` y del muxer.
   **Nota (2026-11-23, fix CFR):** la unidad (ns) no cambia, pero la semántica del PTS del pipeline real sí se precisa: es **CFR**, es decir `pts_ns = slot * 1e9 / fps` con `slot` entero estrictamente creciente (no el instante real de captura). El jitter de WGC ya no llega al encoder ni al `stts`. Ver "Timestamps" en `docs/ARCHITECTURE.md`.
4. El clip exportado debe empezar en keyframe. El encoder fuerza un IDR cada `target_fps` frames (GOP de 1 s).
5. Addendum (2026-11-27): el guardado pide el snapshot desde `start - 2 s` y corta en el último keyframe a o antes de `start` (`cut_at_keyframe`), no en el primero posterior: así el clip dura lo pedido y no ~1 s menos. El tramo previo (pre-roll, hasta 1 GOP) lo oculta una lista de edición MP4 (`edts/elst`, `Mp4Writer::set_preroll`) en las pistas de vídeo y audio; `mvhd`/`tkhd` llevan la duración presentada. Si `av_window` recorta la cola para casar con el audio, el inicio presentado se adelanta (máx. 100 ms) para compensarlo. El `.clip` v2 conserva el pre-roll (formato sin cambios). El `ReplayBuffer` guarda `replay_duration_seconds + 1` s de frames (un GOP más) para que un clip de la longitud máxima encuentre su keyframe; coste: un GOP de memoria. Si no hay keyframe anterior a `start` (buffer recién arrancado) se usa el siguiente y el clip sale algo más corto.

## Consecuencias

- `MockEncoder` y el trait `Encoder` siguen funcionando. Los tests existentes no cambian.
- El engine usará `VideoEncoder` para el pipeline real. `Encoder` queda como API legacy hasta una versión mayor.
- El muxer MP4 (M2/M10) recibirá `EncodedPacket` y `codec_config()`. El trait `Muxer` también se extenderá de forma aditiva cuando se implemente.

## Alternativas rechazadas

- **Cambiar la firma de `Encoder`** → rompe un contrato estable sin necesidad.
- **Unidades de 100 ns en todo el pipeline** → obliga a cambiar la semántica de `ReplayBuffer` y de los timestamps del engine, que ya usan nanosegundos.
