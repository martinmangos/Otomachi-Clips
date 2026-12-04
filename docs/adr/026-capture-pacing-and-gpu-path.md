# ADR-026: Captura WGC sin interferir con el juego (borrador)

Estado: implementado (pasos 1-4: ritmo, descarte previo a la copia, `Closed`, fuentes `process:`/`auto`; paso 5: ruta GPU). Pendiente: medir con un juego real.

Notas de implementación: `MinUpdateInterval` = medio intervalo (a 143 Hz un valor de 1/fps entregaría ~47 fps por redondeo a vblanks); el descarte previo a la copia usa el mismo umbral. Medición con el escritorio inactivo (1,4 fps reales): 0 descartes y 60 fps codificados; falta medir con un juego.

## Contexto
Usuario: con el juego abierto la grabación "parece ~10 fps" y el juego da
tirones. Log real (`%APPDATA%\OtomachiClips\logs\engine.log`, RTX 3060, monitor
1920x1080 a 143 Hz, NVENC H.264 en uso):
`captured_fps="35.4" encoded_fps="59.8" repeated_fps="31.7" dropped_fps="7.3"`.
Que haya a la vez repeticiones y descartes indica un fallo de ritmo: un frame
que llega poco después de su plazo provoca una repetición del frame anterior y
después se descarta por "temprano". Además cada frame de WGC (hasta 144/s) se
copia GPU→CPU (`CopyResource` + `Map` bloqueante, 8 MB) antes de que el pacer
decida descartarlo, y el BGRA→NV12 se hace en CPU, en el mismo hilo.

## Decisión
1. **Backend: se mantiene WGC.** Ventana (`CreateForWindow`) o monitor. Es lo
   que usan Xbox Game Bar y la captura de ventana/pantalla de OBS. Es seguro
   con anticheat, no tiene borde (ADR previo) y con la optimización de pantalla
   completa (FSO) de Win10+ captura también el "fullscreen exclusivo".
2. **Rechazado: hook en `Present` (Game Capture de OBS).** Es el mejor
   rendimiento, pero inyecta una DLL en el juego: riesgo de baneo (Vanguard,
   EAC, BattlEye) y mantenimiento por API (D3D9/11/12/Vulkan/GL).
3. **No por ahora: DXGI Desktop Duplication.** Solo monitor, mismo coste de
   copia, falla con DRM/UAC y al cambiar de modo. Solo como fallback futuro
   (hecho para Windows 10 en ADR-031).
   ShadowPlay y ReLive usan rutas propias del driver (NvFBC/NVIFR, AMD DVR),
   que no están al alcance de terceros.
4. **Ritmo primero.** El plazo de repetición tiene margen de medio intervalo.
   El descarte se decide con `SystemRelativeTime` *antes* de la copia, y
   `MinUpdateInterval` se fija en ~1/fps cuando el sistema lo admite.
5. **Ruta GPU (después).** BGRA→NV12 con `ID3D11VideoProcessor` en el device
   de captura, y textura NV12 directa al MFT hardware vía
   `IMFDXGIDeviceManager` + `MFCreateDXGISurfaceBuffer`. El MFT software
   también convierte en GPU y lee solo NV12 a memoria del sistema (1,5 B/px);
   la ruta CPU queda como respaldo (ver addendum de 2026-11-27).

## Contratos
`CaptureSource` y `SetSource { source_id }` no cambian. Las fuentes nuevas son
specs de texto que `parse_source` resuelve a `Application { pid }`:
`process:<exe>` (ventana principal del proceso) y `auto` (proceso de la
ventana en primer plano que cubre su monitor). `Capture::next_frame` sigue
entregando BGRA en CPU cuando `gpu_frames=false`; con la ruta GPU activa entrega
una textura y el encoder elige superficie DXGI (MFT hardware) o NV12 leído a CPU
(MFT software). El trait no cambia.

Paso 6 (UI y recuperación): la config y `SetSource` guardan siempre el spec, no
el pid, y la recuperación (ADR-020) lo resuelve en cada reintento. Con fuente
dinámica no hay límite de intentos (reintento cada ≤2 s, `recovery_delay`),
porque un juego cerrado puede tardar en volver; `Recovering` ya cubre la espera.
`WgcCapture` comprueba además `IsWindow` porque `Closed` no siempre se dispara.

## Consecuencias
- El pacing arreglado debería dejar `repeated_fps` ≈ max(0, 60 − captured) y
  `dropped_fps` ≈ max(0, captured − 60). Las copias GPU→CPU bajan de ≤144/s a ≤60/s.
- La ruta GPU quita ~1 GB/s de PCIe/memoria y el NV12 por CPU. Exige que el
  device de captura y el MFT compartan adaptador (el de la salida capturada).
- Cerrar la ventana capturada (`GraphicsCaptureItem::Closed`) debe terminar en
  recuperación (ADR-020), no en repeticiones infinitas del último frame.

## Paso 5: ruta GPU (implementado)
- `WgcCapture::set_gpu_frames(true)` (por defecto en el pipeline; `OTOMACHI_GPU_PATH=0` la desactiva): cada frame de WGC se copia GPU a GPU (`CopyResource`, sin `Map`) a una textura BGRA propia y `next_frame` devuelve `data` vacío. El device D3D11 se crea con `VIDEO_SUPPORT` y protección multihilo, y se comparte con el encoder (`d3d_device()`, `gpu_frame()`). El trait `Capture` no cambia.
- `MfVideoEncoder::with_gpu_device`: si el MFT hardware acepta `MFT_MESSAGE_SET_D3D_MANAGER` (`IMFDXGIDeviceManager`), `encode_gpu` convierte con `ID3D11VideoProcessor` (BGRA a NV12, BT.709 limitado vía color spaces DXGI, recorte par y escalado a `output_resolution` en el mismo paso) hacia un anillo de 12 texturas NV12 y entrega `MFCreateDXGISurfaceBuffer`. Una textura solo se reutiliza cuando los paquetes en vuelo (`gpu_inflight`) dejan sitio. H.264 y HEVC usan la misma ruta (AV1 no tiene MFT en esta GPU).
- Repetición de frames: se vuelve a convertir la última textura BGRA (barato, en GPU).
- Fallback (una línea de log): fallo del video processor, del D3D manager o del NV12 readback (`gpu_frames=false` en "MF video encoder ready"), o error en `encode_gpu`: el pipeline pasa la captura a modo CPU, lee la textura retenida (`read_gpu_frame`) y sigue por `encode_scaled_sync`. La captura nunca falla por esto.
- Medición (RTX 3060, 1920x1080, H.264 NVENC 60 fps, monitor con una página con barras de color y bloques animados; 1 min; mismo escenario, la fuente entregó 24-39 fps reales, no 60+): CPU del engine 38,6-42,5 % de un núcleo con `OTOMACHI_GPU_PATH=0` frente a 5,3 % con la ruta GPU; 0 encodes lentos en ambos; clips de 568 y 587 frames en ~9,5 s, reproducibles (ffprobe). Tests: conversión de color contra `bgra_to_nv12` (tolerancia 4), escalado y codificación real de 36 texturas con reutilización del anillo.

## Paso 5: pruebas del respaldo a CPU (sin hardware no NVIDIA)
- Inyección de fallos en `otomachi-encoder-win::fault` (feature `fault-injection`, activada solo como dev-dependency del engine; sin la feature las comprobaciones son `cfg!` constantes y no hacen nada): `D3dManager` (el MFT rechaza `SET_D3D_MANAGER`), `VideoProcessor` (falla `GpuConverter::new`) y `EncodeGpuAfter(n)` (`encode_gpu` falla en la llamada n+1). Son globales: los tests (`apps/otomachi-engine/tests/gpu_fallback_real.rs`) se serializan con un mutex y se saltan solos sin pantalla, sin MFT por hardware o sin ruta GPU (con `CI` también).
- Cada test arranca el pipeline real, arma el fallo y comprueba: el fallback se registra una sola vez, `pts` estrictamente crecientes, el buffer no se reinicia (un solo `Stream` en los dos primeros casos; dos del mismo tamaño en el tercero, el servicio no vacía el buffer), el clip guardado decodifica con ffmpeg sin errores, tiene tantos frames como paquetes y su duración coincide con la línea de tiempo de los paquetes (+-50 ms).
- Medido (RTX 3060, 60 fps): los dos primeros casos no dejan hueco; el fallo en marcha deja un hueco de ~8 frames (~130 ms) por recrear el MFT; el nuevo encoder arranca en IDR y el MP4 sigue siendo decodificable. Sin bugs en `leave_gpu_path`.

## Paso 5: portátiles híbridos (iGPU + dGPU)
- El device de captura es el adaptador por defecto (normalmente la iGPU que posee la pantalla) y `SET_D3D_MANAGER` solo funciona con un MFT del mismo adaptador. Antes se activaba el primer MFT hardware devuelto por `MFTEnumEx`, que podía ser el de la otra GPU y caer a CPU.
- Con `with_gpu_device`, `init_transform` ordena los MFT hardware (`prefer_adapter`): primero los del adaptador del device (LUID de `IDXGIAdapter::GetDesc` frente a `MFT_ENUM_ADAPTER_LUID`; si el MFT no da LUID, `VendorId` frente a `MFT_ENUM_HARDWARE_VENDOR_ID_Attribute`, que no distingue dos GPU del mismo fabricante). El resto conserva el orden y todos los respaldos siguen igual; sin device (ruta CPU) el orden no cambia. `list_video_encoders` no se toca.
- Log (info, una vez): `encoder adapter selection adapter=<descripción> vendor=0x1002 mft=<nombre> matches_adapter=true|false`. `matches_adapter=false` en un híbrido indica que sigue sin haber MFT en el adaptador de captura.
- Pruebas: función de orden pura (LUID primero, respaldo por fabricante, sin coincidencia, una sola GPU). Sin verificar en un portátil híbrido real (solo RTX 3060 única).

## Paso 5: selección de codificador (estilo OBS)
- Config `video_encoder` (`"auto"` por defecto; ficheros viejos sin el campo = auto) y `SettingsPatch.encoder`, ambos opcionales con `serde(default)` (sin romper el contrato IPC). `EncoderEntry` gana `id` y `adapter` (también con `default`); `EngineConfig` IPC gana `video_encoder`. El id es `vendor:codec:luid` (`nvenc|amd|qsv|hw`, LUID en hex de 16 dígitos) o `software:h264`; fijar un encoder fija también `video_codec` (que sigue siendo el valor persistido del códec).
- `list_video_encoders` devuelve una entrada por (MFT, adaptador) con `MFTEnum2` + `MFT_ENUM_ADAPTER_LUID`, más el MFT software H.264. Con una elección explícita el motor activa solo MFT de ese LUID y crea el device de captura en ese adaptador (`D3D_DRIVER_TYPE_UNKNOWN`) para mantener la ruta GPU. `software:h264` cuenta como opt-in explícito (ADR-017) y, si hay device de captura, convierte en GPU y lee NV12 a CPU (addendum de 2026-11-27); sin device o con `OTOMACHI_GPU_PATH=0` usa la CPU completa. `auto` nunca elige software en silencio.
- Si el id elegido ya no existe (GPU quitada, driver cambiado) se avisa en `status.warning`, se registra y se usa auto.
- Verificado en RTX 3060: auto, NVENC H.264, NVENC HEVC y software H.264 producen clips con el `codec_name` esperado (`tests/encoder_choice_real.rs`). Sin verificar en un portátil híbrido ni con AMD/Intel.

## Addendum 2026-11-27: NV12 en GPU también con el MFT software
- Decisión cambiada: el plan `Software` explícito ya no apaga los frames GPU al iniciar (el respaldo de `auto` sin hardware sigue en CPU). El device solo existe tras `Capture::start`, así que el pipeline mantiene `gpu_frames=true` y lo desactiva después del arranque si no hay device. `OTOMACHI_GPU_PATH=0` sigue forzando la ruta CPU completa (no se pasa device al encoder).
- `Nv12Readback` (`encoder-win/src/gpu.rs`) reutiliza el `ID3D11VideoProcessor` de la ruta hardware: `GpuConverter::convert` hace recorte par, escalado y BT.709 limitado en GPU; un staging texture NV12 (recreado solo si cambia el tamaño) se copia y se empaqueta a CPU. `MfVideoEncoder::encode_gpu` entrega ese NV12 al MFT software con `nv12_memory_buffer`, sin la copia BGRA de 4 B/px ni `bgra_scale_to_nv12`. Anillo DXGI y `IMFDXGIDeviceManager` quedan solo para el MFT hardware; NVENC y las rutas hardware no cambian.
- Si el video processor o el readback fallan, `gpu_active()=false` y `leave_gpu_path` lee la textura retenida en BGRA y sigue con `encode_scaled_sync`: la grabación no se corta. La miniatura cada 2 s sigue usando `read_gpu_frame`.
- Tests: el NV12 leído coincide con `bgra_to_nv12` (`assert_close(..., 4)`) en `software_nv12_readback_matches_cpu_conversion`; `software_encoder_encodes_gpu_texture_via_nv12_readback` codifica 3 texturas con el MFT software. Se saltan (`SKIP`) sin D3D11, sin video processor o sin MFT software.
- Medido en esta PC (RTX 3060, release, 60 iteraciones): conversión CPU 1080p 4,864 -> 4,833 ms/frame (sin cambios); escalado CPU 1440p->1080p 15,082 -> 14,890 ms/frame. Ruta GPU + readback NV12: 1,871 ms/frame a 1080p y 1,472 ms/frame de 1440p a 1080p (~2,6x y ~10x respectivamente). No verificado en AMD/Intel, portátiles híbridos ni AV1 (el plan software solo existe para H.264).
- Doble staging del readback (mismo día): dos texturas NV12 alternas; el frame N se convierte y copia en un slot mientras se hace `Map` del N-1 en el otro (1 frame de latencia, aceptable en un replay buffer). Cada slot guarda sus propios pts/duration para que el sample del MFT corresponda al frame leído; `drain_sync` y el abandono de la ruta GPU (`flush_gpu_readback`) envían el pendiente antes de drenar el MFT, sin perder frames. Cambiar el tamaño vacía el pendiente y recrea ambas staging. Bench en régimen estable: 1,554 -> 1,125 ms/frame a 1080p y 1,429 -> 1,172 ms/frame de 1440p a 1080p. Tests: N entradas → N paquetes tras el drain con pts crecientes e iguales a los de entrada (MF redondea a 100 ns, los tests usan ticks alineados) y un solo frame + drain → 1 paquete. Al pausar se descarta el pendiente (`discard_gpu_readback`): sus pts pertenecen a la línea de tiempo anterior y el buffer se vacía al reanudar. No verificado en GPUs AMD/Intel ni en fallo en marcha con frame pendiente en equipos sin esta GPU.
- Reintento tras fallo puntual (mismo día): el sitio B ya no suelta el encoder viejo sin drenar; usa `drain_and_send` y programa el regreso a GPU con `GpuRetry` (30/60/120/240/300 s, 5 intentos, reinicio tras 60 s sanos), siempre que `OTOMACHI_GPU_PATH` no sea `0` y exista device. Al reintentar se drena el encoder CPU, se limpia `held` y se enciende `gpu_frames`, de modo que el siguiente frame llega como textura y se recrea el encoder con `d3d_device()`; el sitio A sigue siendo permanente y desactiva los reintentos. Tests: backoff puro y `encode_gpu_failure_restores_the_gpu_path_without_losing_frames` (fallo inyectado, 3 Stream, clip decodificado). Sin verificar en AMD/Intel.
