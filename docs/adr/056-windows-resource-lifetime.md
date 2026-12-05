# ADR-056 — Vida de recursos nativos y del dashboard

**Fecha** 2026-12-03. **Estado** Implementado. Validación de transiciones físicas y matriz de hardware pendiente.

## Contexto y problema

WIC inicializaba COM por cada JPEG sin balancear sus referencias. Un cierre propio de la UI podía dejar el temporizador o el resultado de una vista previa en espera. La presión de memoria necesita una forma segura de soltar recursos prescindibles.

## Decisión e invariantes

- WIC equilibra su inicialización COM en el mismo hilo y después de liberar el stream y el codificador. Conserva la titularidad del apartamento de quien llama.
- La ventana sincroniza visibilidad y minimización con WinUI. Inicio detiene su timer, cancela el cliente de IPC y suelta la imagen al quedar oculto. Los trabajos nativos de preview mantienen uno de dos permisos hasta que cierran sus recursos.
- Al reducir una imagen de WGC, los muestreos leen las filas BGRA en la textura mapeada y generan directamente la imagen pequeña. Un guard libera el mapeo al salir de la lectura. La ruta de software que sí necesita el cuadro completo conserva su buffer reutilizable.
- Windows señaliza memoria baja y alta. WinUI rearma una espera de un solo disparo en el umbral opuesto y limpia los iconos y nombres de fuentes al entrar en presión. Las notificaciones y sus handles se cierran con los servicios.
- El motor escucha las notificaciones de suspensión de Windows. Conserva la preferencia y la ventana aún vigente al pausar y arranca una línea temporal nueva al restaurar una captura que seguía habilitada. WGC y Media Foundation siguen usando la recuperación del ADR-020 para errores de dispositivo.
- El diagnóstico DXGI separa consumo y presupuesto locales y no locales. La capa D3D11 y los informes de objetos vivos son explícitos en Debug; carecer de Graphics Tools conserva la ruta normal.

## Alternativas y consecuencias

Se descartaron polling de presión, subidas generales de prioridad, EcoQoS en la captura activa, GC forzado y cambios de GPU sin evidencia. Un preview cancelado puede consumir su permiso hasta que Windows devuelva la captura actual. Al despertar, la sesión que ya estaba grabando vuelve a pagar el arranque de WGC y del codificador.

## Aceptación y verificación

Las pruebas deben cubrir el balance de COM, la intención de reanudar, el mapeo repetido en Direct3D WARP y la igualdad de píxeles al muestrear filas empacadas o con relleno. Para hardware, comparar handles y GPU budgets durante ciclos reales, revisar D3D/DXGI al liberar la sesión y ejecutar la matriz de [cualificación](../testing/production-reliability.md). [Presión de memoria](https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-creatememoryresourcenotification) · [Suspensión](https://learn.microsoft.com/en-us/windows/win32/api/powrprof/nf-powrprof-powerregistersuspendresumenotification) · [WinUI y medios](https://learn.microsoft.com/en-us/windows/apps/develop/performance/optimize-animations-and-media) · [DXGI](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_4/nf-dxgi1_4-idxgiadapter3-queryvideomemoryinfo) · [Map](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-id3d11devicecontext-map) · [Unmap](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-id3d11devicecontext-unmap)
