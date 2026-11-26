# ADR-001: Backend de codificación inicial = Media Foundation (MFT)

- **Fecha:** 2026-11-22
- **Estado:** Propuesto

## Contexto
OtomachiClips necesita codificar video comprimido en hardware. Las opciones principales son NVENC SDK, AMF, Intel VPL y Media Foundation (MFT).

## Decisiones consideradas
| Opción | Pros | Contras |
|--------|------|---------|
| NVENC SDK | Rendimiento excepcional, amplio soporte | Solo NVIDIA, redistribución obligatoria, API C++ compleja |
| AMF | Soporte AMD/Intel, AV1 | API menos madura, documentación limitada |
| Intel VPL / Quick Sync | Integrado en chips Intel | Depende de driver, menor control que SDKs nativos |
| Media Foundation (MFT) | Sin dependencias externas, integrado en Windows, unifica fabricantes | Menos control fino sobre parámetros |

## Decisión
Usar **Media Foundation** como backend inicial unificado. NVENC/AMF/VPL se integran como backends opcionales por fabricante cuando exista justificación y acceso a hardware.

## Consecuencias
- MVP puede funcionar sin SDKs externos.
- Se pierde control fino sobre GOP, rate control y presets específicos de cada GPU.
- Se requiere verificación adicional para confirmar que el MFT usa hardware (no software).

## Alternativas rechazadas
- NVENC directo como backend único → limita a NVIDIA.
- AMF directo → menos maduro.
