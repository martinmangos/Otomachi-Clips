# Technology Assessment — OtomachiClips (M0)

**Fecha:** 2026-11-22  
**Estado:** Documento histórico de M0. La UI elegida fue Tauri 2 y después se retiró en favor de WinUI 3 (ADR-029, 2026-11-27); la comparación de esta sección no refleja la decisión final.

## 1. Captura de video: Windows Graphics Capture vs DXGI Desktop Duplication

| Criterio | WGC | DXGI Duplication |
|----------|-----|------------------|
| API principal | `Windows.Graphics.Capture` (WinRT) | `IDXGIOutputDuplication` (COM) |
| Integración D3D11 | Directa via `GraphicsCaptureSession` | Requiere `ID3D11Texture2D::Map` + copy |
| Fullscreen borderless | Soportado nativamente | Limitado, requiere DXGI 1.2+ |
| Multi-monitor | Sí (por monitor o ventana) | Por monitor |
| Cursor integrado | Sí | No (requiere overlay manual) |
| Rendimiento | Alto (zero-copy GPU→GPU posible) | Medio-alto |
| Madurez | Estable desde Win10 1703+ | Muy estable |

**Decisión provisional:** WGC como principal, DXGI Duplication como fallback.  
**Prueba necesaria:** Validar `Direct3D11CaptureFramePool` con D3D11Interop en hardware real.

## 2. Codificación: Media Foundation vs NVENC SDK vs AMF vs Intel VPL

| Backend | Ventajas | Limitaciones |
|---------|----------|--------------|
| Media Foundation (MFT) | Sin dependencias externas, integrado en Windows | Menos control fino que SDKs nativos |
| NVIDIA NVENC SDK | Excelente rendimiento, soporte amplio | Solo NVIDIA, redistribución obligatoria |
| AMD AMF | Soporte AMD/Intel, AV1 | API más inmadura, menos documentación |
| Intel VPL / Quick Sync | Soporte integrado en chips Intel | Depende de driver, menor control |

**Decisión provisional:** Media Foundation como backend inicial unificado; NVENC/AMF/VPL como backends opcionales por fabricante.  
**Prueba necesaria:** Verificar que el MFT seleccionado usa hardware (no software) en cada GPU.

## 3. Audio: WASAPI Loopback

- Madurez: alta (Windows Vista+).
- Limitación: "Audio por proceso" requiere Windows 10 1709+ y permisos de privacidad.
- Decisión: WASAPI loopback como base; audio por proceso en etapa 2.

## 4. UI: GPUI vs Tauri 2 vs WinUI 3

| Framework | Lenguaje | Rendimiento | Windows nativo | Madurez |
|-----------|----------|-------------|----------------|---------|
| GPUI (Zed) | Rust | Muy alto (GPU-accelerated) | Sí (preview, mejorando) | Pre-1.0 |
| Tauri 2 | Rust + WebView2 | Alto | Sí (maduro) | 2.x estable |
| WinUI 3 | C#/Rust interop | Medio | Nativo | Estable |

**Decisión provisional:** GPUI como candidata principal; validar compilación y DPI en Windows antes de construir toda la UI.  
**Prueba necesaria:** Compilar un "Hello Window" con GPUI en Rust stable actual, verificar escalado 125%/150%.

## 5. Persistencia: SQLite vs TOML/JSON

- SQLite para metadatos y clips indexados (mejor para búsquedas y migraciones).
- TOML para configuración de usuario (legible/editable manualmente).

## Riesgos identificados

| Riesgo | Probabilidad | Impacto | Mitigación |
|--------|-------------|---------|------------|
| GPUI cambios incompatibles pre-1.0 | Media | Alto | Fijar commit/version; evaluar Tauri 2 como fallback |
| MFT usa software encoding silenciosamente | Media | Medio | Verificar D3D11Interop disponible y activo |
| Transferencia iGPU→dGPU costosa | Alta (híbridos) | Medio | Medir; documentar; permitir selección de adaptador |
| Fullscreen exclusive con WGC | Baja | Alto | DXGI Duplication como fallback comprobado |
