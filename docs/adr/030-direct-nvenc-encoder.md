# ADR-030: Encoder NVENC directo (SDK) además del MFT de NVIDIA

- **Fecha:** 2026-11-27
- **Estado:** Aceptado. Fases 0 a 5 implementadas y verificadas en la RTX 3060 de escritorio. Falta la comprobación en el portátil híbrido (lista al final).

## Contexto

- Portátil híbrido (Radeon 780M iGPU con la pantalla + RTX 3050 Laptop): el MFT
  de NVIDIA falla en `IMFActivate::ActivateObject` con `0x8000FFFF`
  (`E_UNEXPECTED`) para H.264 y HEVC. OBS graba con NVENC en el mismo portátil
  porque no usa Media Foundation: carga `nvEncodeAPI64.dll` (viene con el
  driver) y abre la sesión sobre un `ID3D11Device` del adaptador NVIDIA.
- En escritorio el MFT tampoco expone todo: tuning, presets P1-P7, multipass,
  lookahead, y AV1 en RTX 40/50 con control fino.
- Ya existe (ADR-026, paso 5): captura WGC con device D3D11 propio
  (`VIDEO_SUPPORT` + protección multihilo), `set_adapter_luid` para crear ese
  device en el adaptador del encoder elegido, conversión BGRA a NV12 en GPU
  (`GpuConverter`, BT.709 limitado, recorte y escalado) y el respaldo a CPU
  (`leave_gpu_path`) si `encode_gpu` falla.

## Decisión

### 1. FFI propia, generada una vez y versionada (no crate)
- **Crates evaluados (a verificar en la fase 0):** `nvidia-video-codec-sdk`
  está pensado para Linux/CUDA (`cudarc`); no conocemos soporte D3D11 en
  Windows. `nvenc`/`nvenc-sys` antiguos y sin mantenimiento. Ninguno compensa
  la dependencia.
- **Cabecera:** `nvEncodeAPI.h` (Video Codec SDK / `nv-codec-headers` de
  FFmpeg) tiene licencia MIT en su cabecera (**verificado en la fase 0**: el
  `nvEncodeAPI.h` de `nv-codec-headers` n12.0.16.1, "Copyright (c) 2010-2022
  NVIDIA Corporation", permiso para usar, copiar, modificar, publicar y
  distribuir; el aviso completo está copiado en la cabecera de `sys.rs`). El
  SDK completo (muestras, bibliotecas) tiene otra licencia y no se redistribuye
  nada de él.
- **Forma:** `crates/otomachi-encoder-win/src/nvenc/sys.rs` generado una vez
  (bindgen-cli 0.73.2, libclang de pip, objetivo no-Windows para no incluir
  `windows.h`; `GUID` = `windows::core::GUID`; los `NVENCAPI_*_VER` y los GUID
  de códec/preset/perfil se escriben a mano al final del archivo) con bindgen a partir de esa cabecera (solo los tipos usados), con el aviso de
  licencia y tests de `size_of` de las estructuras grandes. Sin bindgen en el
  build, sin enlazado: `LoadLibraryW("nvEncodeAPI64.dll")` +
  `GetProcAddress` de `NvEncodeAPIGetMaxSupportedVersion` y
  `NvEncodeAPICreateInstance`. Escribir a mano `NV_ENC_CONFIG` y sus uniones
  es demasiado propenso a errores.
- **Funciones de la tabla (`NV_ENCODE_API_FUNCTION_LIST`):**
  `nvEncOpenEncodeSessionEx`, `nvEncGetEncodeGUIDCount`/`GUIDs`,
  `nvEncGetEncodeCaps`, `nvEncGetEncodePresetConfigEx`,
  `nvEncInitializeEncoder`, `nvEncReconfigureEncoder`,
  `nvEncRegisterResource`/`Unregister`, `nvEncMapInputResource`/`Unmap`,
  `nvEncCreateBitstreamBuffer`/`Destroy`, `nvEncEncodePicture`,
  `nvEncLockBitstream`/`Unlock`, `nvEncGetSequenceParams`,
  `nvEncDestroyEncoder` (`nvEncRegisterAsyncEvent` solo si hace falta, ver 3).
- **Versión de API:** se compila contra 12.0 (driver Windows >= 522.25, el
  primero con AV1 en Ada). Si `NvEncodeAPIGetMaxSupportedVersion` devuelve
  menos, el backend no está disponible y se usa el MFT.

### 2. Cross-adapter: device de captura en el adaptador NVIDIA (opción a)
- Se reutiliza lo existente: con un `nvenc:<codec>:<luid>` explícito el
  pipeline ya llama a `capture.set_adapter_luid(Some(luid))`. WGC acepta un
  device de cualquier adaptador; el sistema hace la copia entre adaptadores.
  En un híbrido sin MUX el juego suele renderizar en la dGPU y la composición
  va a la iGPU, así que la copia existe de todos modos (suposición: medir).
- NVENC registra las texturas NV12 del anillo de `GpuConverter` en ese mismo
  device: cero copias propias.
- **Rechazado por ahora:** (b) textura compartida NT handle + keyed mutex
  iGPU a dGPU: más código y sincronización entre devices; solo si (a) mide mal
  (`captured_fps` bajo o CPU/GPU de DWM alta en el portátil). (c) readback a
  CPU: ya es el respaldo genérico (MFT/software) y no se duplica en NVENC.

### 3. Entrada, salida y modo
- **Entrada:** NV12 de `GpuConverter` (ya da escalado a `output_resolution` y
  BT.709). NVENC acepta `ARGB` (= `B8G8R8A8` en memoria) y convierte por dentro,
  pero sin escalado y con una matriz de color que no controlamos; se descarta
  salvo que una medición lo justifique.
- Cada textura del anillo se registra una vez (`NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX`,
  `NV_ENC_BUFFER_FORMAT_NV12`) y se mapea/desmapea por frame.
- **Modo síncrono** primero: `nvEncEncodePicture` y `nvEncLockBitstream` justo
  después. Sin B-frames la salida es 1:1. Si p99 de encode supera medio
  intervalo (4,1 ms a 120 fps) en la RTX 3060, se pasa a modo asíncrono con
  eventos (`nvEncRegisterAsyncEvent`) y anillo de bitstreams, como
  `gpu_inflight` del MFT.
- **Salida:** Annex-B (H.264/HEVC) u OBU (AV1) en `EncodedPacket`, `pts` =
  `inputTimeStamp` en ns, keyframe = `pictureType` IDR. `codec_config()` =
  `nvEncGetSequenceParams` (VPS/SPS/PPS Annex-B o sequence header AV1), el mismo
  contrato que el MFT (ADR-008/021): el muxer no cambia.
- `request_keyframe` = `NV_ENC_PIC_FLAG_FORCEIDR` en el siguiente frame.

### 4. Parámetros
- GOP = `gop_frames` (= fps, 1 s), `idrPeriod` igual, `frameIntervalP = 1`
  (sin B-frames), `repeatSPSPPS = 1`, sin lookahead.
- Rate control: CBR a `bitrate_kbps` con VBV de 1 s. Si el cambio de rate
  control en curso en esta rama añade un modo (CBR/VBR), NVENC lo mapea
  (`NV_ENC_PARAMS_RC_CBR`/`VBR`, `maxBitRate`) sin campo nuevo.
- Preset desde `quality_preset` existente: `rendimiento` P3, `equilibrado`
  P5, `alta` P6, `personalizado` P5. Tuning `HIGH_QUALITY` (lo que hace OBS
  para grabar); `LOW_LATENCY` no aporta en replay. Multipass apagado al
  principio.
  - **Nota 2026-11-30:** para reducir el impacto y los slots saltados a
    1080p120, `rendimiento` pasa a P1 con tuning `LOW_LATENCY`;
    `equilibrado`/`personalizado` a P4 (`HIGH_QUALITY`); `alta` sigue en P6
    `HIGH_QUALITY`. El tuning sale del preset (`nvenc::encoder::tuning_for`) y
    es el mismo en `nvEncGetEncodePresetConfigEx` y en
    `NV_ENC_INITIALIZE_PARAMS`. CBR, sin B-frames ni lookahead, multipass
    apagado y GOP = fps no cambian (el SDK los acepta con `LOW_LATENCY`).
    Medido en RTX 3060 sin carga (`perf_latency_and_bitrate`, `OTOMACHI_TEST_PRESET`):
    el tiempo de envío p50 es 0,2-0,35 ms en P5, P4 y P1 (dentro del ruido);
    la diferencia solo se ve bajo carga de GPU.
- Códecs por adaptador con `nvEncGetEncodeGUIDs` + `nvEncGetEncodeCaps`
  (ancho/alto máximos, `NV_ENC_CAPS_NUM_MAX_BFRAMES` irrelevante). AV1 solo si
  el GUID está.
- 30/60/120 fps: `frameRateNum/Den` = fps/1.

### 5. Integración
- Trait `VideoEncoder`, `EncodedPacket`, IPC y esquema SQLite **sin cambios**.
- Nuevo `nvenc` módulo con `NvencEncoder` (mismos métodos inherentes que
  usa el pipeline: `encode_gpu`, `drain_sync`, `gpu_active` = true,
  `backend_name` = "NVENC SDK H.264|HEVC|AV1", `is_hardware` = true,
  `request_keyframe`, `codec_config`).
- Fachada `WinVideoEncoder` (enum `Mf | Nvenc`) en `otomachi-encoder-win` con
  esos métodos y `impl VideoEncoder`; `with_choice` decide el backend. El
  pipeline solo cambia el constructor y el tipo (`MfH264Encoder::with_choice`
  pasa a `WinVideoEncoder::with_choice`).
- Orden: id `nvenc:*` explícito o `Auto` cuyo adaptador del device es NVIDIA
  (`VendorId` 0x10DE) y hay device GPU: SDK primero, MFT de ese LUID después,
  y luego lo de hoy. Sin device GPU (`OTOMACHI_GPU_PATH=0`, respaldo a CPU) se
  usa el MFT: NVENC no tiene ruta CPU en este ADR. `Auto` no cambia de
  adaptador (no despierta la dGPU de un portátil por su cuenta).
- `OTOMACHI_NVENC_SDK=0` desactiva el backend (diagnóstico A/B).
- Ids: se conserva `nvenc:<codec>:<luid>`. `list_video_encoders` añade una
  entrada NVENC por adaptador NVIDIA y códec que el SDK soporte aunque no haya
  MFT (o cuyo MFT no active), sin duplicar ids existentes.
- Log una vez: `nvenc sdk ready api=<max> driver_api=<v> adapter=<nombre>
  codec=<c> preset=P<n>` o `nvenc sdk unavailable reason=...` y caída al MFT.

### 6. AMD AMF directo
No ahora. El MFT de AMD funciona en la 780M y AMF es una API C++ con vtables
propias (más FFI que NVENC). Revisar si aparece un fallo como el de NVIDIA, si
falta AV1 en RDNA3 por MFT o si se piden controles de calidad que el MFT no da.

### Nota 2026-11-28: frames en vuelo (pipelining síncrono)

El modo síncrono se mantiene (`enableEncodeAsync = 0`, sin eventos ni hilos nuevos), pero ya no se hace
`nvEncLockBitstream` justo después de cada `nvEncEncodePicture`. `NvencEncoder` usa un anillo de
`DEPTH` ranuras (por defecto 3, `OTOMACHI_NVENC_DEPTH` en 1..=4), cada una con su textura NV12, su
bitstream de salida, el recurso de entrada mapeado y los metadatos del frame. Se envía el picture en
la ranura libre y se hace lock del bitstream más antiguo solo cuando hay más de `DEPTH-1` pendientes,
como `NvEncoder`/OBS con `output_delay = buf_count - 1`. El coste es un **retraso de salida de 2 frames**
(3 si `DEPTH=4`); `OTOMACHI_NVENC_DEPTH=1` restaura el comportamiento anterior (lock por frame).
`GpuConverter` usa `NVENC_POOL_SIZE = 3` texturas para que cada picture en vuelo tenga la suya.
`drain_sync` vacía las pendientes en orden de pts, `discard_pending()` las descarta al reiniciar la
línea de tiempo (pausa), y `Drop` drena antes de destruir los bitstreams. `request_keyframe` sigue
marcando el siguiente frame enviado y el flag de keyframe viaja con el paquete. Las rutas MFT y de
software no cambian.

## Alternativas rechazadas
- **Crate de terceros:** ver 1.
- **Arreglar el `E_UNEXPECTED` del MFT:** no hay código nuestro que depurar
  (falla dentro del MFT de NVIDIA antes de recibir el D3D manager); el SDK lo
  evita y además da los controles que faltan.
- **FFmpeg (`h264_nvenc`):** dependencia enorme y LGPL/GPL para lo que son
  ~18 funciones.

## Consecuencias
- Riesgos:
  - Driver: API < 12.0 no tiene backend SDK (MFT de respaldo). Al compilar contra
    12.0 las versiones de estructura (`NV_ENC_*_VER`) deben coincidir; un error
    da `NV_ENC_ERR_INVALID_VERSION`.
  - Licencia: confirmar el texto MIT de `nvEncodeAPI.h` antes de versionar
    `sys.rs`; no se distribuye ningún binario de NVIDIA.
  - Sesiones: GeForce limita sesiones simultáneas (8 en drivers actuales,
    compartidas con OBS/Discord/ShadowPlay). `NV_ENC_ERR_OUT_OF_MEMORY` o
    `INCOMPATIBLE_CLIENT_KEY` al abrir: log claro y caída al MFT (que cuenta
    contra el mismo límite y puede fallar igual).
  - Optimus: grabar con NVENC mantiene la dGPU encendida (batería, ventilador).
    Por eso `Auto` no cambia de adaptador. Un TDR o suspensión de la dGPU tumba
    el device: `encode_gpu` falla y entra el respaldo existente.
  - Copia entre adaptadores de WGC: coste no medido (fase 5).
  - Pruebas: solo RTX 3060 de escritorio aquí; el caso híbrido solo se valida
    con la lista de abajo en el portátil.
- Lo que no cambia: muxer, `.clip` v2, contratos IPC, captura.

## Plan por fases (una ejecución del implementador cada una)

Cada fase: `cargo check --workspace --all-targets`, `.\scripts\check.ps1` en
verde. Los tests reales se saltan solos sin GPU NVIDIA, sin
`nvEncodeAPI64.dll` o con `CI`.

0. **FFI y carga.** `nvenc/sys.rs` (bindgen una vez, licencia copiada, tests de
   `size_of`), `nvenc/api.rs`: cargar la DLL, versión máxima, tabla de
   funciones, `fn probe(device) -> Caps` (GUIDs de códec, tamaño máximo).
   Verificación (3060): test real imprime API máxima y códecs (H.264 y HEVC,
   sin AV1 en Ampere); test sin DLL simulado devuelve "no disponible" sin
   pánico.
1. **Sesión y un frame.** `NvencEncoder::new(settings, device)`: sesión,
   preset/tuning, init, `nvEncGetSequenceParams`, encode de una textura NV12
   síncrono. Verificación: el primer paquete es IDR, `codec_config` contiene
   SPS/PPS (H.264) y VPS/SPS/PPS (HEVC).
2. **Anillo y GOP.** Registrar el anillo de `GpuConverter`, `encode_gpu`
   (BGRA -> NV12 -> NVENC), GOP = fps, sin B, `request_keyframe`, `drain_sync`,
   Drop libera en orden (unmap, unregister, bitstreams, destroy).
   Verificación: 300 frames a 1080p60, `pts` crecientes, un IDR por segundo,
   MP4 escrito con el muxer actual decodifica con ffprobe sin errores y
   `nb_frames` = paquetes; p50/p99 de encode registrados (decide síncrono o
   asíncrono).
3. **Fachada y pipeline.** `WinVideoEncoder`, orden SDK -> MFT en `with_choice`,
   `OTOMACHI_NVENC_SDK`, logs, `backend_name`. Cambiar el constructor en
   `pipeline.rs` (coordinar con el cambio de fallback/rate control en curso:
   hacer rebase antes). Verificación: `tests/encoder_choice_real.rs` amplía
   casos: `nvenc:h264:<luid>` y `nvenc:hevc:<luid>` dan backend "NVENC SDK" y
   clip con `codec_name` correcto; con `OTOMACHI_NVENC_SDK=0` sale el MFT;
   `gpu_fallback_real.rs` sigue verde (con `EncodeGpuAfter(n)` aplicado
   también al backend SDK).
4. **Listado y rate control.** `list_video_encoders` añade entradas SDK sin
   duplicar; mapeo de `quality_preset` y del modo de rate control; AV1 si el
   GUID está. Verificación (3060): la lista no cambia de longitud respecto a hoy
   (mismas GPU/códecs); bitrate medido con ffprobe a +-10 % de lo pedido a 8,
   16 y 30 Mbit/s; 30/60/120 fps con duración correcta (+-50 ms).
5. **Medición.** 1 min a 1080p60 con un juego: CPU del engine, `captured_fps`,
   `encoded_fps`, `dropped_fps`, encodes lentos, SDK frente a MFT en la 3060.
   Actualizar este ADR y `docs/STATE.md`. Async solo si la fase 2 lo pidió.

### Lista de comprobación en el portátil híbrido (780M + RTX 3050 Laptop)
1. `engine.log`: `nvenc sdk ready` con API, driver y `adapter=NVIDIA GeForce RTX 3050 Laptop GPU`.
2. Selector: aparecen NVENC H.264 y HEVC de la 3050 (y AMD de la 780M); `auto` sigue en la 780M.
3. Elegir `nvenc:h264:<luid>`: grabar 1 min de juego en pantalla del portátil, guardar clip; ffprobe `codec_name=h264`, sin errores de decodificación, duración correcta.
4. Igual con HEVC. Repetir con monitor externo conectado (si el puerto va a la dGPU, cambia el adaptador de salida).
5. Comparar `captured_fps`/`dropped_fps` y CPU con la misma escena en AMD MFT: si NVENC pierde frames por la copia entre adaptadores, abrir la opción (b).
6. Con batería y en modo ahorro: la grabación sigue o cae al respaldo con un aviso, sin cuelgue.
7. Con OBS grabando NVENC a la vez: ambos funcionan o el nuestro cae al MFT/AMD con un log claro.
8. `OTOMACHI_NVENC_SDK=0`: se reproduce el `E_UNEXPECTED` del MFT y el aviso de respaldo (confirma que el SDK es lo que lo arregla).

## Resultados de las fases 0 a 2 (RTX 3060 de escritorio, driver 621.24)

- **Fase 0.** `Api::load` + `probe`: la DLL declara API 13.1 (la cabecera es la
  12.0; el driver acepta lo anterior). Códecs: H.264 (máx. 4096x4096) y HEVC
  (máx. 8192x8192); **AV1 no está** en la RTX 30, como se esperaba. Sin la DLL
  (`load_from` con un nombre inexistente) devuelve `Err("... not found")` sin
  pánico. Los asserts de `size_of`/`align_of`/`offset_of` que emite bindgen
  están en `sys.rs` como comprobaciones en tiempo de compilación.
- **Fase 1.** `NvencEncoder::new` abre la sesión sobre el `ID3D11Device` del
  adaptador NVIDIA (por LUID), preset P5 + tuning `HIGH_QUALITY`, CBR, GOP =
  fps, sin B, `repeatSPSPPS`, VUI BT.709 limitado. El primer paquete es IDR y
  trae SPS/PPS (H.264) o VPS/SPS/PPS (HEVC); `codec_config()` también
  (`nvEncGetSequenceParams`).
- **Fase 2.** Las texturas NV12 del anillo de `GpuConverter` se registran al
  verlas por primera vez; `encode_gpu` (BGRA a NV12 a NVENC) y `encode_nv12`
  síncronos, `request_keyframe` (`FORCEIDR`), `drain_sync` vacío (no hay cola),
  `Drop` libera registros, bitstream y sesión en ese orden. 300 frames a
  1080p60: `pts` crecientes, IDR en 0/60/120/180/240, el flujo Annex-B elemental (sin MP4; el muxer llega en la fase 3) pasa
  `ffmpeg -v error -i x -f null -` sin errores con 300 frames (H.264 y HEVC).
- **Latencia y bitrate** (build release, 1080p, contenido de ruido sobre
  gradiente = peor caso, CBR 16000 kbit/s, P5 HQ, 10 s por caso, ritmo real):

  | Caso | encode p50 | encode p99 | kbit/s medidos |
  |---|---|---|---|
  | H.264 60 fps | 4,62 ms | 9,97 ms | 16849 |
  | H.264 120 fps | 4,56 ms | 5,12 ms | 17007 |
  | HEVC 60 fps | 3,51 ms | 5,51 ms | 16790 |
  | HEVC 120 fps | 3,30 ms | 4,77 ms | 16409 |

  La conversión BGRA a NV12 en GPU cuesta 0,03 ms de p50 (p99 0,2 ms). El
  bitrate queda a +2,6 % a +6,3 % del pedido (dentro de +-10 %).
- **Decisión síncrono/asíncrono:** el criterio de la sección 3 (p99 por encima
  de medio intervalo: 4,17 ms a 120 fps) **se incumple** en H.264 a 120 fps
  (p50 4,56 ms) y también en HEVC 120 (p99 4,77 ms); a 60 fps el p99 de H.264
  (9,97 ms, un pico) supera el medio intervalo de 8,3 ms. El contenido de
  prueba es el peor caso (ruido); con imagen de juego real será menor, pero
  hasta medirlo en la fase 5 el modo síncrono bloquea el hilo de captura/encode
  más de lo deseable a 120 fps: se recomienda implementar el modo asíncrono
  (`nvEncRegisterAsyncEvent` + anillo de bitstreams) antes o durante la fase 3
  si la fase 5 lo confirma. A 60 fps el modo síncrono cabe (p50 < 5 ms).
- **Sorpresas de la API:** la cabecera 12.0 usa `NV_ENC_CONFIG_VER` con versión
  de estructura 8 (no 7); `NVENCAPI_VERSION` lo evalúa mal bindgen (hay que
  calcularlo a mano); el `ID3D11Texture2D` de origen del `GpuConverter` necesita
  `BIND_RENDER_TARGET` para el video processor (ya lo tienen las capturas WGC).
  Las texturas NV12 del anillo (render target + shader resource) se registran
  sin problemas con `pitch = 0`.

## Resultados de las fases 3 a 5 (2026-11-27, RTX 3060, driver 621.24)

**Fallo de `check.ps1` (exit 101) y access violation intermitente.** Reproducido
en `2163276`: 4 tests NVENC (`probe_lists_codecs`, `first_packet_is_idr_with_headers`,
`request_keyframe_forces_idr`, `stream_300_frames_gop_and_decodes`) fallan con
`nvEncOpenEncodeSessionEx: INVALID_VERSION (15)`; los 34 demás pasan. Causa:
varios tests crean sesiones NVENC/MFT en paralelo en el mismo proceso y el driver
no accepta esa concurrencia; la misma carrera explica la access violation vista
dos veces. Arreglo: `hw_lock()` (`Mutex` de proceso en `otomachi-encoder-win`)
serializa los tests que abren hardware. 4 ejecuciones seguidas (3 con hilos por
defecto, 1 con `--test-threads=1`): 38 pasan, 0 fallan. No se borró ni se ignoró
ningún test.

**Integración.** `WinVideoEncoder` (`Mf | Nvenc`) es el tipo que usa `pipeline.rs`;
`quality_preset` → P3/P5/P6 y CBR de 1 s de `EncoderSettings`. Para un id
`nvenc:*` o `Auto` sobre un device NVIDIA se intenta SDK → MFT → respaldo CPU ya
existente. `OTOMACHI_NVENC_SDK=0` fuerza el MFT y `backend=` en el log distingue
`nvenc-sdk` de `mf`; la línea "En uso" añade `· SDK`. La lista de encoders no
cambia (las entradas NVENC ya venían del MFT). Si cambia el SPS/PPS al caer al
MFT, el servicio vacía el buffer (`changed_codec_config_clears_the_replay_buffer`).
`gpu_fallback_real.rs` fija `OTOMACHI_NVENC_SDK=0` para no mezclar dos SPS/PPS en
un solo clip; el inyector `encode_gpu` también cubre el backend SDK.

**Medición fase 5**, 1920x1080, `flip_source` a pantalla completa, 65 s por caso,
engine release, una línea `pipeline stats` por caso, clip guardado de 15 s y
verificado con ffprobe/ffmpeg:

| Caso | CPU engine | capturados | codificados | repetidos | descartados | encodes lentos/s | kbps medidos (objetivo) | clip (duración / frames / A-V) |
|---|---|---|---|---|---|---|---|---|
| SDK 60 | 0,60 % | 64,4 | 60,0 | 0,3 | 4,7 | 0 | 1 673 (8 000) | 15,004 s / 900 decodificados / 0 ms |
| MFT 60 | 0,61 % | 64,1 | 59,9 | 0,1 | 4,4 | 0 | 1 702 (8 000) | 15,000 s / 900 / 0 ms |
| SDK 120 | 0,84 % | 143,7 | 119,9 | 0 | 23,8 | 0 | 3 802 (16 000) | 15,000 s / 1 800 / 1 ms |
| MFT 120 | 1,03 % | 143,3 | 119,6 | 0 | 23,7 | 0 | 3 724 (16 000) | 15,002 s / 1 800 / 2 ms |

El `nb_frames` del contenedor (949/1 887) cuenta también el pre-roll recortado por
`elst`; `-count_frames` da 900/1 800, exactamente fps × 15 s. `ffmpeg -f null -`
decodifica los cuatro clips sin errores. El bitrate no llega al objetivo porque
`flip_source` pinta un color plano por frame: CBR no rellena con bits de relleno
cuando la escena es trivial. Con ruido (peor caso, fase 2) sí está dentro de ±10 %
del objetivo (14 400–17 600 kb/s para 16 000).

**Sync frente a async.** Con el contenido real de `flip_source` (test ignorado
`perf_latency_flip_source`): H.264 1080p60 p50 4,58 ms / p99 4,85 ms; 1080p120
p50 4,51 ms / p99 4,80 ms. El p99 sigue algo por encima del criterio de 4,17 ms,
pero de extremo a extremo se sostienen 119,9 fps codificados a 120 con 0 encodes
lentos y sin pérdida de paquetes; el anillo asíncrono no aporta aquí y se deja
fuera. Revisar si aparecen frames perdidos con otra escena o GPU.

**Log esperado en el portátil híbrido** al elegir `nvenc:h264:<luid>` de la 3050:
```
nvenc sdk selected on this capture adapter luid=0x... adapter="NVIDIA GeForce RTX 3050 Laptop GPU" choice=Hardware { luid: ... }
nvenc sdk ready backend="nvenc-sdk" api=13.1 adapter="NVIDIA GeForce RTX 3050 Laptop GPU" luid=0x... codec="H.264" preset=P5 size=1920x1080 fps=60 bitrate_kbps=8000
capture device created on the selected encoder's adapter luid=0x...
encoded stream started backend="NVENC SDK H.264" hardware=true
```
Con `OTOMACHI_NVENC_SDK=0` aparece `nvenc sdk disabled` / `video encoder ready
backend="mf"` y, si el MFT falla, el aviso de respaldo a Auto. `Auto` no cambia
de adaptador: en la iGPU sigue saliendo el MFT de AMD.
