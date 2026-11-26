# ADR-010: Muxer MP4 propio en Rust puro y `.mp4` como salida reproducible

- **Fecha:** 2026-11-23
- **Estado:** Aceptado

## Contexto

Los clips se guardaban como `.clip` (contenedor binario propio) más un `.h264` Annex-B sin contenedor. Ninguno se reproduce en un reproductor normal sin pasos extra, y el `.clip` no es un formato que la UI ni terceros puedan abrir. M2 exige un muxer MP4 real.

Las opciones eran: (a) el sink writer de Media Foundation, (b) el crate `mp4` de crates.io, (c) un muxer propio.

- (a) Acopla el muxer a Windows y a COM, y no es testeable en otras plataformas.
- (b) Está orientado sobre todo a lectura; el escritor cubre poco y el control de la tabla de muestras (`stts`, `stss`, `stsc`, `co64`) queda oculto.
- (c) Es más código, pero el formato de la tabla de muestras es pequeño y bien definido. Se puede validar byte a byte en tests y con `ffprobe`/`ffmpeg`.

## Decisión

1. **Muxer propio** en `otomachi-media`: `mp4::Mp4Writer<W: Write + Seek>` (escritura en una pasada, `moov` al final) y `annexb` (split de NAL, Annex-B → AVCC, construcción de `avcC`). Sin dependencias nuevas.
2. **Alcance acotado:** H.264, una pista de vídeo, sin B-frames (sin `ctts`), `moov` al final, `mdat` con cabecera `largesize` (16 bytes, siempre; evita reescribir el archivo al superar 4 GiB), `co64` cuando hace falta.
3. **Contrato del muxer:** muestras en orden de decodificación = presentación; PTS en nanosegundos (ADR-008), rebaseados a 0; la primera muestra es keyframe.
4. **Salida del engine (modo real):** `<base>.clip` **y** `<base>.mp4`. `ClipMetadata::file_path` y `ReplaySaved.path` apuntan al `.mp4`. El `.clip` se conserva como copia fiel de los paquetes.
5. **Se retira el `.h264`:** el `.mp4` es reproducible por los mismos reproductores y evita duplicar el contenido. Modo `--simulated`: solo `.clip` (sus datos no son H.264).
6. El trait `Muxer` y `MockMuxer` no cambian (contrato estable).

## Consecuencias

- El `.clip` y el `.mp4` ocupan espacio por duplicado. Aceptado: el `.clip` es el formato de referencia hasta que se decida si se elimina.
- Si el encoder empieza a usar B-frames, el muxer tendrá que escribir `ctts` (hoy rechaza PTS decrecientes).
- Sin `faststart`, el `.mp4` no es reproducible en streaming antes de terminar la descarga; para clips locales no importa.
- Validación: `crates/otomachi-media/tests/mp4_real_h264.rs` genera un MP4 con el encoder MF real (640x360, 60 frames) y comprueba `ffprobe` (`codec_name=h264`, dimensiones, `nb_frames=60`) y `ffmpeg -f null` sin errores. Se omite si `ffprobe`/`ffmpeg` no están en PATH.

## Alternativas rechazadas

- **Sink writer de Media Foundation** → acopla a Windows/COM y oculta la tabla de muestras.
- **Crate `mp4`** → orientado a lectura, poco control del escritor; añade una dependencia para ~400 líneas de formato bien definido.
- **Mantener `.h264` junto al `.mp4`** → duplicaba almacenamiento sin ventaja para el usuario.
- **Cambiar el trait `Muxer`** → rompe un contrato estable; el muxer nuevo es un tipo independiente.
