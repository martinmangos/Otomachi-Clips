# ADR-031: codificación por hardware según el adaptador de captura

- **Fecha y corte de la investigación:** 2026-11-27
- **Estado:** Implementado y medido en una laptop híbrida Intel + NVIDIA. Falta cubrir el resto de la matriz de hardware antes de darlo por verificado para distribución.
- **Prioridad:** Urgente para M7 y para la primera distribución al grupo de pruebas.
- **Alcance:** Motor Rust de Windows, diagnóstico local y validación en NVIDIA, AMD e Intel, con atención a las laptops con gráfica integrada o híbrida.

## Resumen

Se mantiene **Windows Graphics Capture (WGC) + Direct3D 11 + Media Foundation**. La selección global del primer MFT que abre se reemplaza por una **escalera de rutas ordenada por el adaptador D3D11 de captura (LUID)**. Cada ruta se **comprueba codificando** antes de usarla. Ninguna GPU se da por soportada porque otra funcionó: cada combinación de GPU, driver y códec se verifica en el equipo donde corre, y el motor trae un diagnóstico que cualquier probador puede ejecutar y enviar.

## Contexto

### Qué hacen los referentes

- **ShadowPlay / NVIDIA App** usa NVENC en GeForce. Solo cubre NVIDIA. [Notas de NVIDIA App](https://www.nvidia.com/en-au/software/nvidia-app/release-highlights/) · [NVIDIA Capture SDK](https://developer.nvidia.com/capture-sdk)
- **OBS Studio** integra NVENC, AMF y Quick Sync por separado y exige que el encoder esté en la GPU que compone. Su NVENC con texturas compartidas no admite una GPU distinta a la de OBS y, si el usuario la elige, pasa a la variante sin texturas ([`nvenc.c`](https://github.com/obsproject/obs-studio/blob/master/plugins/obs-nvenc/nvenc.c)). Su AMF crea el dispositivo en el adaptador de OBS y rechaza un `VendorId` distinto de AMD, con alternativa por cuadros en CPU ([`texture-amf.cpp`](https://github.com/obsproject/obs-studio/blob/master/plugins/obs-ffmpeg/texture-amf.cpp)). Su ejecutable exporta `NvOptimusEnablement` y `AmdPowerXpressRequestHighPerformance` ([`OBSApp.cpp`](https://github.com/obsproject/obs-studio/blob/master/frontend/OBSApp.cpp)), así que en un híbrido arranca en la GPU de alto rendimiento. Detecta lo que soporta cada PC con procesos de prueba separados ([ADR-033](033-per-pc-capability-detection.md)). En equipos híbridos pide ejecutar OBS en la GPU que corresponde a la fuente ([guía de GPU](https://obsproject.com/kb/gpu-selection-guide)).
- **Medal** elige automáticamente NVIDIA, AMD o Intel y pide usar el encoder por GPU. [Arquitectura según Medal](https://medal.tv/learn/game-recorder-no-fps-drop)

La práctica que adoptamos es la que comparten: codificar en hardware **en la misma GPU que tiene los cuadros**, sin pasar píxeles por RAM, y medir el efecto en el juego. "Igual o mejor que OBS o ShadowPlay" solo se afirma con la comparación de la sección de validación, en el mismo equipo y con la misma fuente.

### Estado del código antes de este ADR

- `WgcCapture` crea el dispositivo D3D11 en el adaptador predeterminado. WGC entrega BGRA, se copia dentro de la GPU, `ID3D11VideoProcessor` convierte a NV12 y el MFT recibe la superficie por `IMFDXGIDeviceManager` y `MFCreateDXGISurfaceBuffer`.
- `init_transform` usaba `MFTEnumEx` sin LUID. La lista "de hardware" combinaba `HARDWARE | SYNCMFT | ASYNCMFT`. Esas banderas **suman categorías**, así que entraban MFT que no son de hardware: `Microsoft AVC/HEVC DX12 Encoder` y `HEVCVideoExtensionEncoder` aparecían como `hardware=true` y `vendor=Software`.
- `enable_gpu` enviaba `MFT_MESSAGE_SET_D3D_MANAGER` sin consultar `MF_SA_D3D11_AWARE` y, si fallaba, seguía usando **la misma instancia** para la ruta en RAM.
- El anillo NV12 liberaba una textura por cada paquete de salida. El contrato de [`ProcessInput`](https://learn.microsoft.com/en-us/windows/win32/api/mftransform/nf-mftransform-imftransform-processinput) permite que el MFT retenga la muestra, y no hay relación entre un paquete y una textura concreta.
- No se fijaba el modo de control de tasa. El valor por defecto depende del MFT: el H.264 de Microsoft usa [VBR sin restricciones](https://learn.microsoft.com/en-us/windows/win32/medfound/h-264-video-encoder).
- El servicio solo limpiaba el replay al cambiar la resolución. Un encoder nuevo con otra descripción de códec dejaba los paquetes anteriores descritos con SPS/PPS que no les correspondían.
- `shutdown_transform` no llamaba a `IMFShutdown`, que los [MFT asíncronos](https://learn.microsoft.com/en-us/windows/win32/medfound/asynchronous-mfts) deben implementar.
- `scripts/benchmark.ps1` pasaba a `--pipe` un nombre sin `\\.\pipe\`, así que el motor se cerraba al arrancar y la fase B nunca podía medir.

## Mediciones del 2026-11-27 (laptop híbrida)

Equipo: Windows 11 25H2 (build 26200); Intel UHD Graphics `8086:A788` (driver 32.0.101.6790) y NVIDIA GeForce RTX 4070 Laptop `10DE:2860` (driver 610.62). La pantalla interna la presenta la Intel. Se midió con una sonda temporal que llama directamente a Media Foundation y con el motor release.

1. **`MFTEnum2` con el LUID sí filtra en este equipo.** El LUID de la Intel devuelve solo los MFT de Intel y el de NVIDIA solo los de NVIDIA, en H.264, HEVC y AV1. Los objetos devueltos no traen el atributo `MFT_ENUM_ADAPTER_LUID`. `MFTEnumEx` lista primero NVIDIA y duplica las entradas de Intel.
2. **Con el proceso en la iGPU (por defecto), los tres MFT de NVIDIA fallan en `ActivateObject` con `0x8000FFFF`.** Fallan incluso con un dispositivo D3D11 sobre la RTX y enumerados con su LUID. `CoCreateInstance` directo falla igual, tanto en MTA como en STA.
3. **Con el proceso en la dGPU**, probado con la exportación [`NvOptimusEnablement`](https://developer.download.nvidia.com/devzone/devcenter/gamegraphics/files/OptimusRenderingPolicies.pdf), los MFT de NVIDIA se activan y codifican H.264, HEVC y AV1 con texturas D3D11. En ese modo el adaptador predeterminado pasa a ser la RTX y **DXGI mueve las salidas de monitor a la RTX** aunque la pantalla siga conectada a la Intel. La enumeración de salidas de DXGI no sirve para saber qué GPU está cableada a la pantalla.
4. **Que `SET_D3D_MANAGER` tenga éxito no demuestra compatibilidad.** El MFT de NVIDIA acepta el manager de un dispositivo Intel y falla después en `SetOutputType` (`0xC00D6D76`). Los MFT de Intel rechazan el manager de un dispositivo NVIDIA (`0x80070057`). Todos declaran `MF_SA_D3D11_AWARE = 1`.
5. **Un `SET_D3D_MANAGER` fallido deja inservible esa instancia.** `SetOutputType` falla después con `0xC00D6D76`, así que la antigua "ruta en CPU" sobre la misma instancia nunca podía funcionar. Con el dispositivo en la RTX, el código anterior terminaba en `Microsoft AVC DX12 Encoder` para H.264, en `HEVCVideoExtensionEncoder` (síncrono, en CPU) para HEVC y **fallaba del todo en AV1**.
6. **Control de tasa sin configurar** (720p60, objetivo 12 000 kbit/s, 5 s de ruido en movimiento): Quick Sync H.264 12 260–12 269, HEVC 12 525–12 549, AV1 12 579–12 588; NVIDIA H.264 12 197–13 026, HEVC 12 295–13 200, AV1 13 171–13 425. Un keyframe cada 60 cuadros y orden de decodificación igual al de presentación en los seis.
7. **El MFT AV1 de la Intel UHD no usa el codificador de video, aunque se anuncia como hardware.** En el motor a 1920×1200@60 consumió 282 % de un núcleo y 51 % del motor 3D, sin uso del motor de video, y entregó **17,1 de 60 FPS** (41 huecos/s, 4 765 kbit/s de 16 000). La tabla de [`intel/media-driver`](https://github.com/intel/media-driver) (driver de Linux del mismo hardware) indica que Alder Lake y Raptor Lake solo **decodifican** AV1. Es una evidencia indirecta para Windows que coincide con la medición. La fila anterior de este ADR que daba AV1 "por hardware" en una Intel UHD i5-1335U (misma familia) no demostraba aceleración real.
8. **Línea base del motor anterior** (1920×1200@60, H.264, 16 000 kbit/s, escritorio casi estático, 75 s): Quick Sync con texturas; 60,0 FPS codificados (5,1 capturados, 56,4 repetidos, 1,6 descartados); 15 898 kbit/s; **12,5 % de un núcleo**; 311 MB de working set; motor de video de la Intel al 18 % y procesamiento de video al 10 %. En cada arranque de captura se intentaba primero el MFT de NVIDIA, que fallaba.

Reportes externos relacionados. Son anécdotas sin verificar: orientan las pruebas pero no las sustituyen.

- Un usuario reporta `E_UNEXPECTED` al activar los MFT de NVIDIA en una RTX A500 de portátil ([foro de NVIDIA](https://forums.developer.nvidia.com/t/nvidia-hevc-encoder-mft-catastrophic-failure/328995), sin respuesta oficial).
- Otros proyectos reportan que en algunos equipos híbridos la enumeración solo ofrece los encoders de la GPU de pantalla, o que el filtro por LUID no se respeta ([waffle](https://github.com/frstycodes/waffle/pull/61), [voxhold](https://github.com/LoonEman1/voxhold-native-rust/pull/59), [clipper](https://github.com/Gipssik/clipper/pull/1)). **Por eso el LUID solo ordena los candidatos; la prueba de codificación es la que decide.**
- El H.264 de AMD duplicó el bitrate pedido hasta que se fijó el control de tasa con `ICodecAPI` ([filmcraft, RX 6900 XT](https://github.com/storytold/filmcraft/pull/1575), [CoreVideoPro](https://github.com/iamfatness/CoreVideoPro/issues/601)).
- Un fallo de acceso dentro de `mfx_mft_h264ve_64.dll` en Windows 11 26H2 con UHD 630 ([Cap](https://github.com/CapSoftware/Cap/pull/4244)) y renegociaciones de tipo en Intel UHD ([videorc](https://github.com/TheOrcDev/videorc/pull/884)).
- Errores de secuencia al manejar eventos de MFT asíncronos ([mediaway](https://github.com/nyxways/mediaway/pull/88)).

## Decisión

### 1. Adaptador de captura

- La captura sigue creando el dispositivo en el adaptador predeterminado. Su LUID se lee con `IDXGIDevice::GetAdapter` → `DXGI_ADAPTER_DESC.AdapterLuid` en cada sesión y al recrear el dispositivo.
- **No se exporta `NvOptimusEnablement` ni `AmdPowerXpressRequestHighPerformance`**, a diferencia de OBS, que además compone escenas en la GPU. OtomachiClips solo captura y codifica. En una híbrida con la pantalla en la iGPU, la ruta sin copia es codificar en la iGPU: el juego presenta cuadros hacia ella y la dGPU queda libre para el juego. Forzar la dGPU en todos los portátiles la despierta, gasta batería y movería la captura entre adaptadores. El usuario que quiera NVENC puede asignar el motor a "Alto rendimiento" en Windows. En ese caso la captura se crea en la RTX y la escalera elige NVENC sola (medido en el punto 3).
- No se intenta deducir el cableado de monitores con las salidas de DXGI (punto 3).

### 2. Inventario

- "Hardware" es solo lo que devuelve la enumeración con `MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER`, sin banderas de categorías síncronas ni asíncronas. El fabricante es un dato adicional.
- Por códec se consulta [`MFTEnum2`](https://learn.microsoft.com/en-us/windows/win32/api/mfapi/nf-mfapi-mftenum2) con [`MFT_ENUM_ADAPTER_LUID`](https://learn.microsoft.com/en-us/windows/win32/medfound/mft-enum-adapter-luid) (Windows 10 1703 o posterior) y se mantiene `MFTEnumEx` de hardware como segunda fuente. Si `MFTEnum2` falla o no devuelve nada, la escalera continúa con la enumeración global.
- Los MFT de software que no son el H.264 de Microsoft (como los DX12) no entran en la selección automática. El diagnóstico los lista.
- `GetEncoders` sigue sin abrir sesiones de codificación.

### 3. Escalera de rutas

En este orden, probando **todos** los candidatos de un nivel antes de bajar:

1. **Texturas D3D11** del dispositivo de captura: primero el hardware listado para su adaptador y luego el resto. El filtro por LUID solo ordena: un MFT que de verdad codifica esas texturas es compatible aunque Windows lo liste en otro sitio. Los incompatibles fallan rápido en el manager o en los tipos.
2. **NV12 en RAM** con hardware del adaptador de captura.
3. NV12 en RAM con el hardware de cualquier otro adaptador.
4. **H.264 por software** de Microsoft, solo con `allow_software_encoder`. HEVC y AV1 no tienen alternativa por software.

Cada intento:

- usa una **activación nueva** (`ActivateObject`) y la libera con `IMFActivate::ShutdownObject` si falla (punto 5);
- desbloquea el MFT asíncrono y, para texturas, exige [`MF_SA_D3D11_AWARE`](https://learn.microsoft.com/en-us/windows/win32/medfound/mf-sa-d3d11-aware) antes de enviar el manager, y [negocia los tipos después](https://learn.microsoft.com/en-us/windows/win32/medfound/direct3d-aware-mfts);
- **prueba de arranque:** codifica cuadros sintéticos hasta obtener un primer paquete que sea keyframe y una descripción de códec completa, dentro de un plazo. La instancia usada en la prueba se descarta y la sesión real activa otra limpia.

Se registra una línea al iniciar o recuperar la captura (`video encoder ready`) con la versión de Windows, el adaptador (nombre, fabricante y LUID), el MFT, el códec, el tamaño, los FPS y la ruta (`hardware, D3D11 texture`, `hardware, NV12 in system memory` o `software`). Cada ruta descartada registra su causa y HRESULT una sola vez. Nunca hay mensajes por cuadro. `OTOMACHI_GPU_PATH=0` sigue forzando NV12 en RAM.

### 4. Control de tasa

Se fija **VBR con pico limitado** con [`ICodecAPI`](https://learn.microsoft.com/en-us/windows/win32/medfound/h-264-video-encoder): tasa media = la configurada, máxima = 1,5×, búfer de 1 s. El MFT puede rechazar propiedades opcionales: lo rechazado se registra. Para elegirlo se midió a 720p60 con objetivo 12 000 kbit/s en los seis MFT de Intel y NVIDIA, que aceptaron las cuatro propiedades (kbit/s; H.264 / HEVC / AV1 donde hay tres valores):

| Contenido | Sin configurar | CBR | VBR con pico |
|---|---|---|---|
| Imagen estática, Intel | 3 354 / 2 208 / 4 879 | 3 375 / 2 208 / 6 006 | 1 750 / 2 208 / 4 412 |
| Imagen estática, NVIDIA | 5 631 / 1 134 / 2 089 | 5 631 / 1 134 / 2 089 | 2 577 / 776 / 1 368 |
| Ruido en movimiento, Intel (rango) | 12 260–12 588 | 12 228–12 525 | 12 131–12 501 |
| Ruido en movimiento, NVIDIA (rango) | 12 197–13 425 | 12 197–13 727 | 12 448–12 873 |

Con ruido, VBR se queda en +1 % a +7 % del objetivo y CBR llega a +14 %. En imagen estática, habitual en un replay (menús, pausas), VBR escribe menos en cinco de los seis casos e igual en el sexto. Los AMD no están medidos; el diagnóstico mide el bitrate de cada ruta para comprobarlo.

### 5. Vida útil de las superficies

Cada cuadro NV12 viaja en una muestra de [`MFCreateTrackedSample`](https://learn.microsoft.com/en-us/windows/win32/api/mfidl/nf-mfidl-mfcreatetrackedsample). Su textura vuelve al pool solo cuando [`SetAllocator`](https://learn.microsoft.com/en-us/windows/win32/api/mfidl/nf-mfidl-imftrackedsample-setallocator) avisa de que nadie más la retiene. El pool está acotado: si se agota, el motor espera dentro del plazo del encoder (backpressure) y, si el MFT no devuelve nada, falla y entra en el fallback.

### 6. Replay y descripción del códec

- Antes de publicar un stream, su descripción debe estar completa: SPS y PPS en H.264; VPS, SPS y PPS en HEVC; la cabecera de secuencia en AV1. Puede llegar tarde o en banda.
- Si el stream nuevo tiene el mismo códec, tamaño y descripción, se conserva la ventana y se sigue desde su keyframe.
- Si cambia, los paquetes anteriores **conservan su propia descripción** como generación retirada. Al guardar se exporta una sola generación: la que más video contiene dentro de la ventana pedida. La generación retirada se descarta cuando queda fuera de esa ventana. Nunca se aplica una descripción nueva a paquetes viejos.
- El orden de decodificación sigue igual al de presentación (sin cuadros B). Habilitarlos requiere otra decisión sobre DTS, `ctts` y el muxer.

### 7. Rendimiento sostenido

Que un MFT se anuncie como hardware no garantiza tiempo real (punto 7). El pipeline mide los FPS codificados en ventanas de 5 s. Si dos ventanas seguidas quedan por debajo del 90 % del objetivo, lo registra y lo informa una vez en `warning` del estado del motor, que el panel muestra, con la sugerencia de usar H.264 o bajar FPS o resolución. **No cambia el códec por su cuenta**: cambiaría el formato de los clips que el usuario eligió.

Perfiles de partida: 720p30 H.264 en equipos modestos; 1080p60 donde se sostenga en una partida; 120 FPS solo si se sostienen de forma medida. La migración respeta los ajustes guardados.

### 8. Diagnóstico para probadores

`otomachi-engine --diagnose-encoders` lista los adaptadores, el adaptador de captura y los MFT de cada códec. Prueba cada ruta, mide cuántos FPS puede codificar y escribe el resultado con los HRESULT de los fallos. No captura la pantalla: usa cuadros sintéticos. **La matriz de hardware se llena con estos informes**, no con la memoria de una sola GPU.

### 9. Liberación de los MFT de hardware

En el equipo de prueba, los `nvEncMFT*.dll` ejecutan un trabajo en cola después de terminar el stream. Si el MFT se libera de inmediato, ese trabajo accede a memoria ya liberada y **mata el proceso** (violación de acceso en un hilo de `RTWorkQ`). Ocurre también con el motor anterior: 3 de 4 corridas de 30 encoders se caían; con la escalera nueva y sin pausa solo sobrevivía 1 de 6. `MFT_MESSAGE_COMMAND_FLUSH`, `IMFShutdown` y mantener Media Foundation iniciada no lo evitan. Esperar entre el fin del stream y la liberación sí: con 10 ms sobrevivieron 10 de 10 corridas, y con 25 ms, 20 de 20 (600 ciclos, texturas y RAM, driver 610.62).

El motor espera **25 ms antes de liberar cualquier MFT de hardware**. No depende del fabricante: nada garantiza que otro driver no tenga el mismo trabajo pendiente, y la pausa solo cuesta al soltar un encoder (cambio de resolución, recuperación, parada o sondeo).

## Resultado de la implementación (2026-11-27)

Código en `crates/otomachi-encoder-win`: `ladder.rs` (escalera sin dependencias de hardware), `inventory.rs`, `adapter.rs`, `encoder/` (sesión, configuración, entrada, salida, prueba de arranque y selección), `gpu/` (convertidor y pool con `IMFTrackedSample`) y `diagnose/`. El replay con generaciones está en `apps/otomachi-engine/src/service/generations.rs` y el aviso de rendimiento en `sustained.rs`.

Medido en la laptop híbrida:

- `otomachi-engine --diagnose-encoders` (29 s, 1080p60). Con la captura en la Intel elige Quick Sync con texturas (H.264 282 FPS, HEVC 261, AV1 33: **demasiado lento**). Con un dispositivo en la RTX y el proceso en la iGPU elige Quick Sync por RAM (223 / 211 / 34 FPS). El código anterior llegaba en ese caso al MFT DX12 de Microsoft (H.264) o fallaba (AV1).
- Fallos inyectados a mitad de sesión en release: manager y procesador de video, hueco máximo de 1 cuadro; fallo al codificar, 3 cuadros. Los clips se guardan y FFmpeg los decodifica sin errores.
- 10 pares de corridas alternadas de 40 s a 1920×1200@60: CPU de media 14,6 % de un núcleo antes (11,7–18,1) y 15,9 % después (13,4–18,6). Son unos **1,4 puntos de un núcleo más**, un 0,04 % del total de un i9-14900HX de 32 hilos. No se ha aislado la causa; la candidata es el seguimiento de muestras (un `IMFTrackedSample` y su aviso por cada cuadro). Es el precio de respetar el contrato de `ProcessInput`. Working set: +10 a 15 MB. En la corrida de 75 s, 60 FPS codificados y ningún encode lento. Fuente: escritorio casi estático, no un juego.
- Desde que arranca la captura hasta el encoder listo: unos 490 ms antes y 570 ms después (4 corridas de cada uno). La prueba de arranque cuesta unos 80 ms.
- La ruta de texturas codifica 60 cuadros con un pool de 12 sin agotarlo: Quick Sync devuelve las muestras. Una prueba automática comprueba que una muestra retenida no libera su textura.

## Validación

### Matriz de hardware

Esta tabla registra dónde se ha **comprobado** el motor. No decide qué soporta cada PC: eso se detecta en el propio equipo ([ADR-033](033-per-pc-capability-detection.md)).

| Equipo | Estado al 2026-11-27 |
|---|---|
| Laptop híbrida Intel UHD (Raptor Lake) + RTX 4070 Laptop | Rutas, fallos inyectados, cierre y control de tasa medidos. Faltan un juego real con PresentMon, el modo dGPU (MUX) con el motor completo, batería, suspensión y una sesión larga. |
| Escritorio NVIDIA | Mediciones anteriores de [ADR-026](026-capture-pacing-and-gpu-path.md) (H.264, HEVC). Falta repetir con la escalera nueva. |
| Intel UHD i5-1335U | Auditoría anterior (H.264, HEVC, AV1 produjeron paquetes; sobre AV1, ver punto 7). Falta repetir. |
| AMD Radeon dedicada | **Sin verificar.** |
| APU AMD / híbrida AMD + NVIDIA o AMD | **Sin verificar.** |
| Intel Arc o Core Ultra (AV1 por hardware) | **Sin verificar.** |
| Qualcomm (Windows on Arm) | Fuera del alcance actual. |

Un equipo cuenta como verificado cuando su informe de `--diagnose-encoders` muestra la ruta esperada, una grabación real se guarda y decodifica, y el juego no empeora sus tiempos de cuadro (criterio siguiente).

### Método

En release, con una secuencia de juego reproducible y la misma fuente, resolución, códec, bitrate, energía y driver: sin motor, con el motor anterior y con el nuevo, alternando el orden y repitiendo. Medir p50/p95/p99 de tiempo de cuadro con [PresentMon](https://github.com/GameTechDev/PresentMon) (`scripts/benchmark.ps1`), CPU y RAM del motor, motores de GPU y VRAM, cuadros capturados, repetidos y perdidos, tiempo hasta el primer replay guardable y latencia de guardado. Para comparar con OBS o ShadowPlay, usar la misma secuencia y el mismo bitrate y, para la calidad, VMAF junto a revisión visual.

### Casos que deben quedar cubiertos

- Un candidato que solo acepta RAM cede ante otro que sí acepta texturas (prueba automática sin hardware: `ladder::tests::a_memory_only_candidate_yields_to_a_texture_capable_one`).
- Fallos inyectados del manager, del procesador de video o de la codificación a mitad de sesión: el clip guardado se abre y decodifica sin errores, también cuando cambia la descripción del códec con el mismo tamaño.
- Un MFT que anuncia el códec y falla con la combinación pedida deja un diagnóstico útil, y el software solo arranca con permiso.
- Propiedad de las superficies: más cuadros que el tamaño del pool, drenaje y reinicio, sin reutilizar una textura retenida.
- Varios guardados durante una sesión y tras un fallo, verificados con `ffprobe`, decodificados con FFmpeg y reproducidos en WinUI.
- Equipos de la matriz, ventana sin bordes, DX11/DX12, cambio de resolución o monitor, suspensión y reanudación, batería y sesión larga.

**Criterio de activación para la distribución:** la matriz cubierta con hardware real, clips válidos y ninguna regresión reproducible de tiempos de cuadro frente a la línea base del mismo equipo, con el margen acordado antes de interpretar los resultados. En CI, los casos que se omiten por falta de hardware lo dicen en su salida. Las pruebas que abren encoders siguen serializadas por los cierres observados en el driver de Intel.

## Alternativas evaluadas

| Tecnología | Ventaja y coste para OtomachiClips |
|---|---|
| **NVENC directo sobre D3D11** | Presets P1–P7, multipasada, AQ, lookahead y control del GOP. No resuelve el punto 2: el dispositivo tendría que ser de la RTX igualmente. [Guía NVENC 13.1](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/nvenc-video-encoder-api-prog-guide/index.html) · [límite de sesiones](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/nvenc-application-note/index.html) |
| **AMD AMF directo** | Control de calidad y tasa, PreAnalysis, DirectCapture. Justificarlo con una Radeon que muestre una mejora o un fallo medido del MFT. [AMF](https://github.com/GPUOpen-LibrariesAndSDKs/AMF) |
| **Intel VPL** | Selección de implementación y parámetros finos; considerarlo ante un fallo reproducible del MFT. [libvpl](https://github.com/intel/libvpl) |
| **D3D12 Video Encode** | Común a varios fabricantes (AV1 desde 24H2), pero exige gestionar colas, referencias e interoperabilidad con la captura D3D11. [Documentación](https://learn.microsoft.com/en-us/windows-hardware/drivers/display/video-encoding-d3d12) |
| **FFmpeg y bibliotecas Rust** | Referencia externa de validación; como backend añade distribución y licencias. |

La decisión se reabre ante un fallo reproducible en un equipo del grupo o una mejora medida (estabilidad, calidad a igual bitrate o coste de grabación) que un prototipo directo pueda demostrar con la misma captura y parámetros.

## Relación con otros ADR

Desarrolla [ADR-001](001-encoding-backend.md) y [ADR-021](021-video-codecs-hevc-av1.md); respeta la política de software de [ADR-017](017-encoder-visibility-no-silent-software.md), la ruta GPU de [ADR-026](026-capture-pacing-and-gpu-path.md), el ritmo de [ADR-027](027-capture-120-fps.md) y [ADR-030](030-gap-backfill-and-padding.md), el contrato de paquetes de [ADR-008](008-encoded-packet-contract.md), las generaciones de [ADR-009](009-pipeline-restart-generations.md), el muxer de [ADR-010](010-mp4-muxer.md) y la recuperación de [ADR-020](020-capture-recovery.md).
