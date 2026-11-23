//! Arranque automático del motor junto al dashboard.
//!
//! Al iniciar, el dashboard sondea el Named Pipe del motor. Si no responde,
//! lanza `clipcore-engine.exe` desde el mismo directorio que el ejecutable del
//! dashboard. El bundle NSIS instala el motor ahí (sidecar `externalBin`, sin el
//! sufijo de target triple).
//!
//! El motor se lanza sin ventana de consola y **no** queda ligado al dashboard:
//! el `Child` se descarta y cerrar el dashboard no termina el motor, así el
//! replay sigue capturando. Para detenerlo hay que terminar `clipcore-engine.exe`
//! desde el Administrador de tareas.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Nombre del motor tal como queda instalado junto al dashboard.
pub const ENGINE_EXE_NAME: &str = "clipcore-engine.exe";

/// Tiempo máximo para considerar que el pipe del motor no responde.
const PROBE_TIMEOUT: Duration = Duration::from_millis(750);

/// Ruta donde debería estar el motor: hermano del ejecutable del dashboard.
pub fn sibling_engine_path(desktop_exe: &Path) -> Option<PathBuf> {
    desktop_exe.parent().map(|dir| dir.join(ENGINE_EXE_NAME))
}

/// Ruta del motor si existe como fichero junto al dashboard.
pub fn find_engine(desktop_exe: &Path) -> Option<PathBuf> {
    sibling_engine_path(desktop_exe).filter(|path| path.is_file())
}

/// Sondea el pipe y, si el motor no responde, lanza el motor hermano.
///
/// Cualquier fallo se registra con `tracing` y no impide abrir el dashboard:
/// la UI ya muestra el estado "sin conexión" mientras el motor no esté activo.
pub async fn ensure_engine_running(pipe_name: &str) {
    if engine_responds(pipe_name).await {
        tracing::debug!(pipe = pipe_name, "engine already running");
        return;
    }

    let desktop_exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            tracing::warn!(%err, "cannot resolve dashboard executable path; engine not started");
            return;
        }
    };

    let Some(engine) = find_engine(&desktop_exe) else {
        tracing::warn!(
            expected = %ENGINE_EXE_NAME,
            dir = ?desktop_exe.parent(),
            "clipcore-engine.exe not found next to the dashboard; engine not started"
        );
        return;
    };

    match spawn_detached(&engine, pipe_name) {
        Ok(child) => {
            tracing::info!(pid = child.id(), path = %engine.display(), "engine started");
            // `child` se descarta aquí a propósito: no se espera ni se mata el motor.
        }
        Err(err) => {
            tracing::error!(%err, path = %engine.display(), "failed to start engine");
        }
    }
}

/// `true` si el motor contesta en el pipe (incluso con un error de dominio).
async fn engine_responds(pipe_name: &str) -> bool {
    #[cfg(windows)]
    {
        let message = clipcore_ipc::get_engine_status_request(0);
        let probe = clipcore_ipc::transport::one_shot(pipe_name, &message);
        matches!(tokio::time::timeout(PROBE_TIMEOUT, probe).await, Ok(Ok(_)))
    }
    #[cfg(not(windows))]
    {
        let _ = pipe_name;
        false
    }
}

#[cfg(windows)]
fn spawn_detached(engine: &Path, pipe_name: &str) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;

    /// `CREATE_NO_WINDOW`: proceso de consola sin ventana.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut command = std::process::Command::new(engine);
    command
        .arg("--pipe")
        .arg(pipe_name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(dir) = engine.parent() {
        command.current_dir(dir);
    }
    command.spawn()
}

#[cfg(not(windows))]
fn spawn_detached(_engine: &Path, _pipe_name: &str) -> std::io::Result<std::process::Child> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "the engine can only be started on Windows",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Directorio temporal único por test (evita carreras entre tests paralelos).
    fn scratch_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("clipcore-launcher-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    #[test]
    fn sibling_path_is_next_to_the_dashboard_exe() {
        let dir = PathBuf::from("install-dir");
        let desktop = dir.join("clipcore-desktop.exe");

        let engine = sibling_engine_path(&desktop).expect("parent exists");

        assert_eq!(engine, dir.join(ENGINE_EXE_NAME));
        assert_eq!(
            engine.file_name().and_then(|n| n.to_str()),
            Some(ENGINE_EXE_NAME)
        );
    }

    #[test]
    fn sibling_path_is_none_without_parent() {
        assert_eq!(sibling_engine_path(Path::new("")), None);
    }

    #[test]
    fn find_engine_returns_none_when_missing() {
        let dir = scratch_dir("missing");
        let desktop = dir.join("clipcore-desktop.exe");

        assert_eq!(find_engine(&desktop), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_engine_returns_path_when_present() {
        let dir = scratch_dir("present");
        let desktop = dir.join("clipcore-desktop.exe");
        let engine = dir.join(ENGINE_EXE_NAME);
        std::fs::write(&engine, b"stub").expect("write stub engine");

        assert_eq!(find_engine(&desktop), Some(engine));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_engine_ignores_a_directory_with_the_same_name() {
        let dir = scratch_dir("dir-named-engine");
        let desktop = dir.join("clipcore-desktop.exe");
        std::fs::create_dir_all(dir.join(ENGINE_EXE_NAME)).expect("create dir");

        assert_eq!(find_engine(&desktop), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
