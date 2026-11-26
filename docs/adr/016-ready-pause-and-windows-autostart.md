# ADR-016: Pausa del pipeline en Ready y autoarranque con Windows

- **Fecha:** 2026-11-23
- **Estado:** Aceptado

## Contexto

Dos problemas afectaban a la experiencia y eficiencia de OtomachiClips:

1. **Uso de CPU/GPU en reposo (`Ready`):** Previamente, el hilo de captura WGC y el hilo de codificación H.264/AAC continuaban ejecutándose a 60 FPS incluso si el motor no estaba grabando (tras `StopCapture` o al arrancar con `--no-autostart`). Aunque `EngineService` descartaba los paquetes recibidos, el pipeline consumía CPU (copias D3D11 a RAM, conversión BT.709 a NV12) y GPU continuamente. Además, el buffer de replay se sobreescribía con frames estáticos o silencio.
2. **Autoarranque con Windows (M10):** El instalador NSIS (ADR-015) instala por usuario en `%LOCALAPPDATA%\OtomachiClips`, pero no había mecanismo en la aplicación para configurar que el dashboard arranque al iniciar sesión en Windows.

## Decisión

### 1. Pausa de captura y codificación en estado `Ready`

- **Extensión de `CaptureRunner`:** Se añaden los métodos `pause(&mut self)`, `resume(&mut self)` y `is_paused(&self) -> bool` al trait multiplataforma `CaptureRunner`, con implementaciones por defecto inocuas para mocks/tests.
- **Coordinación en el hilo de video (`otomachi-engine::pipeline`):**
  - Mientras `paused` está activo (`Ordering::SeqCst`), el hilo duerme en bloques de 50 ms. No realiza llamadas a `WgcCapture::next_frame()`, evitando mapeo y copias de texturas D3D11, conversión de croma a NV12 y codificación MFT.
  - Al pausar, se preservan los paquetes acumulados en `EngineService::replay` para que el usuario pueda guardar un clip de lo ocurrido antes de parar.
  - Al reanudar (`start_replay`):
    - Se reinicializan el pacer y el reloj CFR (`pts = 0`).
    - Se invoca `request_keyframe(&mut self)` en `MfH264Encoder` (`CODECAPI_AVEncVideoForceKeyFrame`) para asegurar que el primer fotograma codificado sea un keyframe IDR.
    - Se actualiza `origin_ns` para reanclar la línea temporal del audio.
    - `EngineService::start_replay` vacía `replay` y `audio_replay` antes de reanudar el runner: los pts reinician en 0 y mezclarlos con paquetes previos a la pausa produciría un MP4 con timing roto.
- **Coordinación en el hilo de audio (`otomachi-engine::audio`):**
  - Mientras está pausado, purga los paquetes WASAPI recibidos y duerme 50 ms sin invocar al encoder AAC ni emitir silencio.
  - Al reanudar, resetea la posición del `AudioTimeline` a 0 y sincroniza su inicio con el nuevo timestamp de origen del video.

### 2. Autoarranque con Windows (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`)

- **Registro de Windows por usuario:** Se añade el módulo `apps/otomachi-desktop/src/autostart.rs` utilizando las APIs nativas de `windows::Win32::System::Registry`.
- **Clave:** `HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run`, valor `"OtomachiClips"` con la ruta absoluta entrecomillada del ejecutable (`std::env::current_exe()`).
- **Comandos Tauri:** `get_autostart` y `set_autostart(enabled: bool)`.
- **Interfaz:** Toggle en la sección de Ajustes ("Iniciar con Windows") que consulta el estado real del registro al inicializar y actualiza el valor de forma reactiva con feedback al usuario.

## Alternativas descartadas

- **Destruir y recrear el hilo del pipeline en `stop_capture`:** Provoca latencia notable al volver a iniciar la grabación (reinicialización de Direct3D11, WGC y transforms COM). Pausar el bucle mantiene las sesiones abiertas con coste cero de CPU/GPU.
- **Autoarranque mediante carpeta de Inicio (`Start Menu\Programs\Startup`):** Crear un acceso directo `.lnk` requiere dependencias COM de Shell adicionales (`IShellLinkW`), mientras que la clave `Run` en `HKCU` es el estándar en Windows para aplicaciones de usuario y no requiere permisos de administrador.

## Consecuencias

- En estado `Ready` el uso de CPU y GPU cae a 0%.
- El buffer de replay previo se preserva al detener la grabación.
- Reanudar la grabación produce clips válidos con keyframe inicial y sincronización audio/video precisa sin desfase temporal.
- El usuario puede activar o desactivar el autoarranque directamente desde la interfaz gráfica de OtomachiClips.
