//! The engine binary writes `<config dir>/logs/engine.log` next to `--config`.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn engine_logs_to_file_beside_config() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("logs").join("engine.log");
    let mut child = Command::new(env!("CARGO_BIN_EXE_otomachi-engine"))
        .args(["--simulated", "--no-hotkey", "--no-autostart", "--pipe"])
        .arg(format!(r"\.\pipe\otomachi-log-test-{}", std::process::id()))
        .arg("--config")
        .arg(dir.path().join("config.toml"))
        .arg("--output-dir")
        .arg(dir.path().join("clips"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut logged = false;
    while Instant::now() < deadline {
        if std::fs::metadata(&log).is_ok_and(|m| m.len() > 0) {
            logged = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(logged, "{} missing or empty", log.display());
}
