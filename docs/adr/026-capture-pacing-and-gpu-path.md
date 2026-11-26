# ADR-026: Captura WGC sin interferir con el juego (borrador)

Estado: parcialmente implementado (pasos 1-4: ritmo, descarte previo a la copia, `Closed`, fuentes `process:`/`auto`). Pendiente: ruta GPU (paso 5).

Notas de implementación: `MinUpdateInterval` = medio intervalo (a 143 Hz un valor de 1/fps entregaría ~47 fps por redondeo a vblanks); el descarte previo a la copia usa el mismo umbral. Medición con el escritorio inactivo (1,4 fps reales): 0 descartes y 60 fps codificados; falta medir con un juego.

## Contexto
Usuario: con el juego abierto la grabación "parece ~10 fps" y el juego da
tirones. Log real (`%APPDATA%\ClipCore\logs\engine.log`, RTX 3060, monitor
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
   copia, falla con DRM/UAC y al cambiar de modo. Solo como fallback futuro.
   ShadowPlay y ReLive usan rutas propias del driver (NvFBC/NVIFR, AMD DVR),
   que no están al alcance de terceros.
4. **Ritmo primero.** El plazo de repetición tiene margen de medio intervalo.
   El descarte se decide con `SystemRelativeTime` *antes* de la copia, y
   `MinUpdateInterval` se fija en ~1/fps cuando el sistema lo admite.
5. **Ruta GPU (después).** BGRA→NV12 con `ID3D11VideoProcessor` en el device
   de captura, y textura NV12 directa al MFT hardware vía
   `IMFDXGIDeviceManager` + `MFCreateDXGISurfaceBuffer`. El MFT software
   conserva la ruta CPU actual.

## Contratos
`CaptureSource` y `SetSource { source_id }` no cambian. Las fuentes nuevas son
specs de texto que `parse_source` resuelve a `Application { pid }`:
`process:<exe>` (ventana principal del proceso) y `auto` (proceso de la
ventana en primer plano que cubre su monitor). `Capture::next_frame` sigue
entregando BGRA en CPU para la ruta software; la ruta GPU va en el encoder Windows.

## Consecuencias
- El pacing arreglado debería dejar `repeated_fps` ≈ max(0, 60 − captured) y
  `dropped_fps` ≈ max(0, captured − 60). Las copias GPU→CPU bajan de ≤144/s a ≤60/s.
- La ruta GPU quita ~1 GB/s de PCIe/memoria y el NV12 por CPU. Exige que el
  device de captura y el MFT compartan adaptador (el de la salida capturada).
- Cerrar la ventana capturada (`GraphicsCaptureItem::Closed`) debe terminar en
  recuperación (ADR-020), no en repeticiones infinitas del último frame.
