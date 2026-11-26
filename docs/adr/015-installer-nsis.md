# ADR-015: Instalador NSIS por usuario con el motor como sidecar

- **Fecha:** 2026-11-23
- **Estado:** Aceptado

## Contexto

M10 exige un instalador. OtomachiClips son dos binarios: el dashboard (Tauri 2) y el motor (`otomachi-engine.exe`, dueño del pipeline de captura y del pipe `\\.\pipe\otomachi-engine`). Sin instalador, el usuario tenía que arrancar el motor a mano antes del dashboard.

Opciones de empaquetado con Tauri 2 en Windows: MSI (WiX, requiere descargar WiX y suele pedir administrador) o NSIS (instalador `.exe`, Tauri descarga NSIS automáticamente, admite instalación sin administrador).

Para el motor: (a) lanzarlo como *sidecar* de Tauri (`bundle.externalBin`), o (b) instalarlo como recurso y lanzarlo a mano desde el código.

## Decisión

1. **Instalador NSIS** (`bundle.targets = ["nsis"]`), `publisher` "OtomachiClips", icono existente (`icons/icon.ico`).
2. **Instalación por usuario** (`bundle.windows.nsis.installMode = "currentUser"`): no requiere administrador; se instala en `%LOCALAPPDATA%\OtomachiClips` y los metadatos van a `HKCU`.
3. **WebView2** con `webviewInstallMode = downloadBootstrapper` (silencioso): si falta el runtime, el instalador lo descarga. No se empaqueta el runtime fijo, que añadiría mucho tamaño al instalador.
4. **Motor como sidecar** `externalBin = ["binaries/otomachi-engine"]`. Tauri exige el fichero `binaries/otomachi-engine-x86_64-pc-windows-msvc.exe` y lo instala junto al dashboard como `otomachi-engine.exe`.
5. **Overlay de build** (`apps/otomachi-desktop/tauri.installer.conf.json`) con el `externalBin`, en vez de en `tauri.conf.json`. Motivo: `tauri-build` copia el sidecar en *cada* build script y falla si no existe. Con la config base, `cargo check`/`cargo test` dejarían de funcionar en un clon limpio sin haber compilado antes el motor. `scripts/build-installer.ps1` pasa el overlay con `cargo tauri build --config`, que `tauri-build` fusiona vía `TAURI_CONFIG`. Consecuencia: un `cargo tauri build` sin el overlay genera un instalador **sin motor**; por eso el script es la vía documentada.
6. **Arranque del motor desde el dashboard** (`engine_launcher.rs`): al iniciar se sondea el pipe con `one_shot` (timeout 750 ms). Si no responde, se lanza `otomachi-engine.exe` hermano del exe con `--pipe <nombre>`, `CREATE_NO_WINDOW` y stdio nulo. Si el motor ya responde (incluso con error de dominio), no se lanza nada.
7. **El motor no se detiene al cerrar el dashboard.** El `Child` se descarta sin `kill` ni `wait`: el replay debe seguir. Parar el motor es responsabilidad del usuario (Administrador de tareas) hasta que exista un control de bandeja/autoarranque (pendiente).
8. **Autoarranque con Windows: pendiente.** Requiere toggle en Ajustes, comandos Tauri y escritura en `HKCU\...\Run`. No se implementa en esta fase.

## Alternativas descartadas

- **MSI (WiX):** exige WiX y, en la práctica, instalación para todos los usuarios. Se puede añadir después si hace falta despliegue corporativo.
- **Motor embebido en el dashboard (un solo exe):** acopla la captura al proceso de UI y el motor dejaría de vivir si se cierra el dashboard, lo que contradice el replay continuo.
- **Motor como recurso (`bundle.resources`):** funciona, pero no hay un nombre estándar de sidecar y pierde el sufijo de target que valida Tauri.
- **Servicio de Windows para el motor:** correcto para captura permanente, pero requiere privilegios de instalación y un instalador por máquina. Queda como evolución futura (ADR pendiente).

## Consecuencias

- `scripts/build-installer.ps1` compila el motor en release, copia el sidecar, instala `tauri-cli ^2` si falta (única instalación de herramientas) y genera `target/release/bundle/nsis/OtomachiClips_<versión>_x64-setup.exe`, copiado a `dist/`.
- Tauri descarga NSIS (y sus plugins) en la primera build; sin red, la build falla y el error se reporta tal cual.
- `apps/otomachi-desktop/binaries/*.exe`, `dist/` y `*-setup.exe` quedan fuera de git.
- En instalaciones con el motor ya en ejecución (por consola), el dashboard no lanza una segunda instancia.
- Si el motor no se encuentra junto al dashboard (p. ej. dev sin compilar el motor), se registra un `warn` y la UI sigue mostrando "sin conexión".
- Sin firma de código: SmartScreen avisará la primera vez. Firma pendiente (requiere certificado).
