# ADR-031: DXGI Desktop Duplication para monitores en Windows 10

- **Fecha:** 2026-11-30
- **Estado:** Aceptado. Implementado en `otomachi-capture-win`; probado en Windows 11 forzando el backend. Falta comprobarlo en un Windows 10 real.

## Contexto

- Windows Graphics Capture dibuja un borde amarillo alrededor del monitor
  capturado. `GraphicsCaptureSession.IsBorderRequired` lo quita, pero solo existe
  desde la build 20348 (Windows 11). En Windows 10 el borde no se puede evitar.
- ADR-026 dejó DXGI Desktop Duplication como "fallback futuro".

## Decisión

- `WgcCapture` usa DXGI Desktop Duplication para fuentes **monitor** cuando
  `ApiInformation::IsPropertyPresent(GraphicsCaptureSession, "IsBorderRequired")`
  es falso. Ventana y aplicación siguen siempre en WGC. El motor no cambia.
- `OTOMACHI_CAPTURE_BACKEND=dxgi|wgc` fuerza el backend para pruebas manuales
  (por ejemplo `dxgi` en Windows 11). Los tests usan el campo privado `force_dxgi`.
- El device D3D11 es el mismo de `create_session`; se busca la salida con el
  mismo `HMONITOR` en su adaptador y se llama a `DuplicateOutput`.
- La sesión WGC (pool y sesión) se crea pero **no se inicia** (`StartCapture` es
  lo que dibuja el borde), así `stop()` y el resto del estado no cambian.
- Marca de tiempo: `LastPresentTime` (QPC) pasado a unidades de 100 ns; sin él, el
  QPC actual. Reutiliza el recorte por `min_interval` y el cálculo de pts de WGC.
  Los frames con `AccumulatedFrames == 0` (solo el puntero) se entregan.
- El cursor no viene compuesto: el escritorio se copia a una textura
  `D3D11_RESOURCE_MISC_GDI_COMPATIBLE` (recreada solo si cambia el tamaño) y se
  dibuja con `GetCursorInfo` + `DrawIconEx`. Un fallo del cursor solo se registra.
- `DXGI_ERROR_ACCESS_LOST` suelta la duplicación y se reintenta en las siguientes
  lecturas (UAC, cambio de modo) sin devolver error.
- Si la configuración de DXGI falla (salida no encontrada, `DuplicateOutput`
  no soportado en portátiles híbridos), se avisa y se usa WGC: un borde es
  mejor que no capturar.

## Consecuencias

- Solo monitor; ventana y aplicación conservan el borde en Windows 10.
- Monitores rotados: no se corrige la orientación del frame ni del cursor (solo
  `warn!`).
- HDR: `DuplicateOutput` entrega el escritorio convertido a SDR.
- El device debe estar en el adaptador de la salida; con el encoder en otra GPU
  (portátil híbrido) la configuración falla y se cae a WGC con borde.
- Contenido protegido (DRM) y el escritorio seguro salen en negro o sin frames.
