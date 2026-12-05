# ADR-016: Pausa del pipeline en Ready y autoarranque con Windows

- **Fecha:** 2026-11-23
- **Estado:** Aceptado

## Contexto

Dos problemas afectaban a la experiencia y eficiencia de OtomachiClips:

1. **Uso de CPU/GPU en reposo (`Ready`):** Previamente, el hilo de captura WGC y el hilo de codificación H.264/AAC continuaban ejecutándose a 60 FPS incluso si el motor no estaba grabando (tras `StopCapture` o al arrancar con `--no-autostart`). Aunque `EngineService` descartaba los paquetes recibidos, el pipeline consumía CPU (copias D3D11 a RAM, conversión BT.709 a NV12) y GPU continuamente. Además, el buffer de replay se sobreescribía con frames estáticos o silencio.
2. **Autoarranque con Windows (M10):** no había forma de configurar desde la app que arrancara al iniciar sesión en Windows.

## Decisión

### 1. Pausa de captura y codificación en estado `Ready`

- **Extensión de `CaptureRunner`:** Se añaden los métodos `pause(&mut self)`, `resume(&mut self)` y `is_paused(&self) -> bool` al trait multiplataforma `CaptureRunner`, con implementaciones por defecto inocuas para mocks/tests.
- **Actualización del 3 de diciembre de 2026.** El runner conserva la configuración en `Ready` y cierra la sesión WGC, el codificador de Media Foundation y el audio WASAPI al pausar. Descarta los eventos pendientes de la generación cerrada.
- El servicio conserva los paquetes que todavía entran en la duración configurada para que se pueda guardar después de pausar. Los paquetes de video y audio, incluidas las generaciones retiradas, caducan aunque no lleguen nuevos cuadros o solicitudes.
- Al reanudar se crea una generación con nuevos relojes de video y audio y el codificador abre el stream en un cuadro clave. El servicio vacía el replay previo antes de aceptar los paquetes de la nueva línea temporal.

### 2. Autoarranque con Windows (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`)

- **Registro de Windows por usuario:** `Autostart` (`OtomachiClips.Core/Platform`), sin permisos de administrador.
- **Clave:** `HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run`, valor `"OtomachiClips"`: la ruta entrecomillada del exe y `--background`, para arrancar en la bandeja sin ventana.
- Cuenta como activado solo si el valor apunta al exe en ejecución: el que dejó otra compilación cuenta como apagado.
- **Interfaz:** interruptor «Iniciar con Windows» en Ajustes. Al desinstalar se borra el valor.

## Alternativas descartadas

- **Mantener el hilo y pausar solo el bucle.** Era la decisión original y evitaba el arranque en frío. Dejar las sesiones abiertas retenía recursos de Direct3D11, WGC, Media Foundation y WASAPI durante todo el tiempo en `Ready`.
- **Autoarranque mediante carpeta de Inicio (`Start Menu\Programs\Startup`):** Crear un acceso directo `.lnk` requiere dependencias COM de Shell adicionales (`IShellLinkW`), mientras que la clave `Run` en `HKCU` es el estándar en Windows para aplicaciones de usuario y no requiere permisos de administrador.

## Consecuencias

- En `Ready` queda el servicio para IPC, recuperación, atajos y vistas previas a petición.
- Se puede guardar el replay previo mientras sus paquetes sigan vigentes.
- Reanudar paga la inicialización de una sesión. El replay vuelve a crecer desde el primer cuadro de la nueva generación.
- El usuario puede activar o desactivar el autoarranque directamente desde la interfaz gráfica de OtomachiClips.
