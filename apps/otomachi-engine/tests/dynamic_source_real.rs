//! Real pipeline: capture `process:<exe>` of a throwaway window, close it, reopen
//! it and check the capture resumes on its own (ADR-020 + ADR-026: the spec is
//! re-resolved on every recovery attempt, not the dead pid).
//!
//! The window is a WinForms form hosted by a renamed copy of `powershell.exe`
//! (unique exe name). Skips (without failing) when WGC is unavailable, when the
//! window cannot be created or when it never delivers frames. Everything it opens
//! is killed at the end.

#![cfg(windows)]

use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use otomachi_capture_win::WgcCapture;
use otomachi_common::{EngineConfig, EngineState};
use otomachi_engine::pipeline::{PipelineRunner, forward_events};
use otomachi_engine::service::EngineService;
use tokio::sync::{Mutex, mpsc};

const EXE: &str = "otomachi_testwin.exe";
const SCRIPT: &str = "Add-Type -AssemblyName System.Windows.Forms; \
    $f = New-Object Windows.Forms.Form; $f.Text = 'OtomachiTestWindow'; \
    $f.Width = 640; $f.Height = 360; $t = New-Object Windows.Forms.Timer; \
    $t.Interval = 40; $i = 0; \
    $t.Add_Tick({ $script:i++; $f.BackColor = [Drawing.Color]::FromArgb(($script:i * 7) % 256, 100, 200) }); \
    $t.Start(); [Windows.Forms.Application]::Run($f)";

fn spawn_window(exe: &std::path::Path) -> Option<Child> {
    Command::new(exe)
        .args(["-NoProfile", "-WindowStyle", "Normal", "-Command", SCRIPT])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

async fn wait_until<F>(service: &Arc<Mutex<EngineService>>, timeout: Duration, mut ok: F) -> bool
where
    F: FnMut(&EngineService) -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if ok(&*service.lock().await) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test]
async fn closing_and_reopening_the_window_resumes_capture() {
    if !WgcCapture::is_supported() {
        eprintln!("SKIP: Windows Graphics Capture not supported");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let ps = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap_or_default())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let exe = dir.path().join(EXE);
    if std::fs::copy(&ps, &exe).is_err() {
        eprintln!("SKIP: cannot copy powershell.exe");
        return;
    }
    let Some(mut window) = spawn_window(&exe) else {
        eprintln!("SKIP: cannot start the test window");
        return;
    };

    let mut config = EngineConfig::default();
    config.replay_duration_seconds = 10;
    let (tx, rx) = mpsc::channel(512);
    let mut service = EngineService::new(config, dir.path()).unwrap();
    service.attach_capture_runner(Box::new(PipelineRunner::new(tx).with_audio(false)));
    let spec = format!("process:{EXE}");
    // The form needs a moment to show up.
    let mut started = false;
    for _ in 0..40 {
        if service.set_source(&spec).is_ok() {
            started = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    if !started {
        eprintln!("SKIP: test window never became capturable");
        let _ = window.kill();
        return;
    }
    service.start_replay().unwrap();
    let service = Arc::new(Mutex::new(service));
    let forwarder = tokio::spawn(forward_events(rx, Arc::clone(&service)));

    let has_packets = |s: &EngineService| s.status().buffer_usage_percent > 0.0;
    let first = wait_until(&service, Duration::from_secs(10), has_packets).await;
    if !first {
        eprintln!("SKIP: the test window delivered no frames");
        service.lock().await.shutdown_capture();
        forwarder.abort();
        let _ = window.kill();
        return;
    }
    assert_eq!(service.lock().await.config().capture_source_id, spec);

    // Close the window: the engine must recover by itself, not give up.
    let _ = window.kill();
    let _ = window.wait();
    let recovering = wait_until(&service, Duration::from_secs(15), |s| {
        s.state() == EngineState::Recovering
    })
    .await;
    assert!(recovering, "engine did not enter Recovering");
    // Stays recovering well past the 5 fixed-source attempts (~31 s).
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(service.lock().await.state(), EngineState::Recovering);

    // Reopen it: a new pid, same spec.
    let mut window = spawn_window(&exe).expect("respawn test window");
    let back = wait_until(&service, Duration::from_secs(30), |s| {
        s.state() == EngineState::Capturing && s.status().buffer_usage_percent > 0.0
    })
    .await;
    let state = service.lock().await.state();
    service.lock().await.shutdown_capture();
    forwarder.abort();
    let _ = window.kill();
    let _ = window.wait();
    assert!(
        back,
        "capture did not resume after reopening (state {state:?})"
    );
}
