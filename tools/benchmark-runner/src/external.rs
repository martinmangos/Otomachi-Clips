//! Another recorder as condition E (ADR-039), driven by a command that takes
//! `start --folder F --window T --fps N --seconds S --kbps K`, `save --folder
//! F` and `stop --folder F`. `start` prints `{"pid": n}` once it records and
//! `save` prints `{"path": clip}`; the clip is validated like the app's.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use crate::scenario::Scenario;

pub struct Recorder {
    /// The program and its fixed arguments.
    command: Vec<String>,
    folder: PathBuf,
    /// The process to measure.
    pub pid: u32,
}

/// Splits `--external`'s value; arguments cannot contain spaces.
pub fn parse_command(text: &str) -> Result<Vec<String>, String> {
    let parts: Vec<String> = text.split_whitespace().map(str::to_string).collect();
    if parts.is_empty() {
        Err("--external needs a command".into())
    } else {
        Ok(parts)
    }
}

/// The last JSON line of `output` holding `key`.
fn answer(output: &str, key: &str) -> Result<serde_json::Value, String> {
    output
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find_map(|mut v| v.get_mut(key).map(serde_json::Value::take))
        .ok_or_else(|| format!("the recorder did not answer with \"{key}\""))
}

impl Recorder {
    fn run(command: &[String], arguments: &[String]) -> Result<String, String> {
        let output = Command::new(&command[0])
            .args(&command[1..])
            .args(arguments)
            .output()
            .map_err(|e| format!("cannot run the recorder: {e}"))?;
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        if output.status.success() {
            Ok(text)
        } else {
            let error = String::from_utf8_lossy(&output.stderr);
            Err(format!("recorder: {}", error.trim()))
        }
    }

    fn arguments(&self, step: &str) -> Vec<String> {
        vec![
            step.to_string(),
            "--folder".into(),
            self.folder.display().to_string(),
        ]
    }

    pub fn start(
        command: &[String],
        folder: &Path,
        window_title: &str,
        scenario: &Scenario,
    ) -> Result<Self, String> {
        let mut recorder = Self {
            command: command.to_vec(),
            folder: std::path::absolute(folder).map_err(|e| e.to_string())?,
            pid: 0,
        };
        let mut arguments = recorder.arguments("start");
        let settings = &scenario.engine;
        for (name, value) in [
            ("--window", window_title.to_string()),
            ("--fps", settings.fps.to_string()),
            ("--seconds", scenario.replay_seconds.to_string()),
            ("--kbps", settings.bitrate_kbps.to_string()),
        ] {
            arguments.extend([name.to_string(), value]);
        }
        let output = Self::run(command, &arguments)?;
        recorder.pid = answer(&output, "pid")?
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or("bad recorder pid")?;
        Ok(recorder)
    }

    /// The saved clip and how long the command took, its own start included.
    pub fn save(&self) -> Result<(PathBuf, f64), String> {
        let started = Instant::now();
        let output = Self::run(&self.command, &self.arguments("save"))?;
        let millis = started.elapsed().as_secs_f64() * 1000.0;
        let path = answer(&output, "path")?;
        let path = path.as_str().ok_or("bad recorder path")?;
        // Same separators as the trial folder, so the clip can be deleted.
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        Ok((path, millis))
    }
}

impl Drop for Recorder {
    /// The recorder is closed even when a trial fails half way.
    fn drop(&mut self) {
        if let Err(error) = Self::run(&self.command, &self.arguments("stop")) {
            eprintln!("  ! {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_is_the_last_line_with_the_key() {
        let output = "warming up\n{\"pid\": 1}\n{\"other\": 2}\n";
        assert_eq!(answer(output, "pid").unwrap(), serde_json::json!(1));
        assert!(answer(output, "path").is_err());
        assert_eq!(
            parse_command("python -I driver.py --adapter 1").unwrap(),
            ["python", "-I", "driver.py", "--adapter", "1"]
        );
        assert!(parse_command("  ").is_err());
    }
}
