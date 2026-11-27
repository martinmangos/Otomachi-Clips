# ADR-006: UI de escritorio = Tauri 2

- **Fecha:** 2026-11-23
- **Estado:** Aceptado; lo sustituirá [ADR-029](029-ui-winui3.md) al completarse la paridad

## Contexto

OtomachiClips necesita un dashboard de escritorio para estado del motor, biblioteca de clips, ajustes y selección de fuentes. El motor ya es un proceso Rust independiente que se comunica por Named Pipes. La hipótesis inicial del proyecto mencionaba GPUI, pero no había una decisión cerrada ni una UI implementada.

## Opciones consideradas

| Opción | Pros | Contras |
|--------|------|---------|
| Tauri 2 | Maduro, WebView2 incluido en Windows, UI iterable con HTML/CSS/JS, binario pequeño, IPC nativo con Rust | Depende de WebView2; el rendering no es GPU-native del todo |
| GPUI | Rust puro, rendering GPU, ideal para UI de alto rendimiento | API inestable, ecosistema joven, más tiempo de integración |
| egui / eframe | Muy simple, sin WebView, buen prototyping | Look inmediato menos nativo, difícil de pulir para un producto |
| Electron | Ecosistema enorme | Proceso Node extra, binario grande, consumo de memoria |

## Decisión

Usar **Tauri 2** con una UI vanilla en HTML/CSS/JS servida desde `apps/otomachi-desktop/ui/`, sin Node ni bundler. Los comandos Tauri (`engine_status`, `save_replay`, etc.) actúan como adaptadores finos sobre el cliente IPC.

## Consecuencias

- La UI se desarrolla y prueba sin recompilar Rust para cambios visuales.
- No se añade una toolchain de JavaScript al proyecto.
- El dashboard depende de WebView2 (presente en Windows 11 y Edge actualizado).
- El proceso de UI sigue siendo ligero; la captura y el encode viven en el motor.
- Si en el futuro se necesita una UI GPU-native, el contrato IPC permite sustituir la capa Tauri sin tocar el motor.

## Alternativas rechazadas

- **GPUI ahora** → riesgo alto por API cambiante; se reevaluará si Tauri limita la experiencia.
- **egui** → buen prototipo, pero menos adecuado para el acabado visual objetivo.
- **Electron** → demasiado peso para un dashboard que solo muestra estado y biblioteca.
