//! Drives `gpu-workload` over its standard input and output.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use otomachi_gpu_workload::metrics::{Distribution, FrameSummary};
use otomachi_gpu_workload::timeline::PhaseReport;

use crate::process::Job;
use crate::scenario::Load;

/// The final line of the workload.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub adapter: String,
    pub width: u32,
    pub height: u32,
    pub iterations: u32,
    pub first_frame: u32,
    pub last_frame: u32,
    pub frames: FrameSummary,
    pub gpu_ms: Distribution,
    #[serde(default)]
    pub phases: Vec<PhaseReport>,
}

pub struct Workload {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
}

pub struct Options<'a> {
    pub load: &'a Load,
    pub title: &'a str,
    pub seed: u64,
    /// `Some` fixes the load; `None` calibrates for these seconds.
    pub iterations: Option<u32>,
    pub calibrate_seconds: u64,
    pub max_seconds: u64,
    /// CSV of every present, written when the workload ends.
    pub frame_log: Option<&'a Path>,
    /// Phases to play; none while calibrating.
    pub timeline: Option<&'a str>,
}

fn arguments(o: &Options<'_>) -> Vec<String> {
    let load = o.load;
    let mut args: Vec<String> = [
        ("--width", load.width.to_string()),
        ("--height", load.height.to_string()),
        ("--fps", load.fps.to_string()),
        ("--adapter", load.adapter.clone()),
        ("--cpu-us", load.cpu_us.to_string()),
        ("--seed", o.seed.to_string()),
        ("--title", o.title.to_string()),
        ("--max-seconds", o.max_seconds.to_string()),
    ]
    .into_iter()
    .flat_map(|(name, value)| [name.to_string(), value])
    .collect();
    match o.iterations {
        Some(n) => args.extend(["--iterations".into(), n.to_string()]),
        None => args.extend([
            "--target-gpu-ms".into(),
            load.target_gpu_ms.to_string(),
            "--calibrate-seconds".into(),
            o.calibrate_seconds.to_string(),
            "--iterations".into(),
            "20".into(),
        ]),
    }
    if let Some(scene) = &load.scene {
        args.extend(["--scene".into(), scene.clone()]);
    }
    if let Some(path) = o.timeline {
        args.extend(["--timeline".into(), path.into()]);
    }
    if let Some(path) = o.frame_log {
        args.extend(["--frame-log".into(), path.display().to_string()]);
        if load.clicks {
            let clicks = path.with_file_name("clicks.csv");
            args.extend(["--clicks".into(), clicks.display().to_string()]);
            if load.click_gaps {
                args.push("--click-gaps".into());
            }
        }
    }
    args
}

impl Workload {
    pub fn start(executable: &Path, options: &Options<'_>, job: &Job) -> Result<Self, String> {
        let mut child = Command::new(executable)
            .args(arguments(options))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("cannot start the workload: {e}"))?;
        job.adopt(&child).map_err(|e| e.to_string())?;
        let stdout = child.stdout.take().ok_or("no workload output")?;
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            stdin: child.stdin.take(),
            child,
            lines,
        })
    }

    pub const fn child(&self) -> &Child {
        &self.child
    }

    /// The next JSON line holding `key`, within `timeout`.
    fn wait_for(&self, key: &str, timeout: Duration) -> Result<serde_json::Value, String> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self
                .lines
                .recv_timeout(left)
                .map_err(|_| format!("the workload never wrote \"{key}\""))?;
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&line)
                && value.get(key).is_some()
            {
                return Ok(value);
            }
        }
    }

    /// Waits for the first presented frame.
    pub fn ready(&self) -> Result<(), String> {
        self.wait_for("ready", Duration::from_secs(20)).map(|_| ())
    }

    pub fn calibrated(&self, timeout: Duration) -> Result<u32, String> {
        let value = self.wait_for("calibrated", timeout)?;
        value["calibrated"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| "bad calibration line".into())
    }

    pub fn send(&mut self, command: &str) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("workload input closed")?;
        writeln!(stdin, "{command}")
            .and_then(|()| stdin.flush())
            .map_err(|e| format!("cannot talk to the workload: {e}"))
    }

    /// Ends the measured window and returns its report.
    pub fn finish(mut self) -> Result<Report, String> {
        self.send("end")?;
        let value = self.wait_for("frames", Duration::from_secs(20))?;
        let _ = self.child.wait();
        serde_json::from_value(value).map_err(|e| format!("bad workload report: {e}"))
    }
}

impl Drop for Workload {
    fn drop(&mut self) {
        self.stdin = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
