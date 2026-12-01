//! An isolated engine: its own pipe, config and clip folder, no hotkey.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use otomachi_ipc::transport::PipeClient;
use otomachi_ipc::{EncoderStatus, EngineStatus, IpcMessage, MessageType};
use tokio::runtime::Runtime;

use crate::process::Job;
use crate::scenario::EngineSettings;

pub struct Engine {
    child: Child,
    pipe: String,
    runtime: Runtime,
    sequence: u64,
    /// Where the engine appends its stage timings (`OTOMACHI_METRICS`).
    pub metrics: PathBuf,
    pub log: PathBuf,
}

pub struct Launch<'a> {
    pub executable: &'a Path,
    pub folder: &'a Path,
    pub window_title: &'a str,
    pub settings: &'a EngineSettings,
    pub replay_seconds: u32,
    pub record: bool,
    /// Extra environment, e.g. `OTOMACHI_NO_GPU_PRIORITY=1`.
    pub environment: &'a [(String, String)],
}

fn config(l: &Launch<'_>) -> String {
    format!(
        "target_fps = {}\ntarget_bitrate_kbps = {}\nquality_preset = \"personalizado\"\n\
         video_codec = \"{}\"\nreplay_duration_seconds = {}\nreplay_enabled = {}\n\
         system_audio_enabled = {}\ncapture_source_id = \"{}\"\noutput_resolution = \"{}\"\n",
        l.settings.fps,
        l.settings.bitrate_kbps,
        l.settings.codec,
        l.replay_seconds,
        l.record,
        l.settings.audio,
        if l.settings.monitor {
            "primary".to_string()
        } else {
            format!("window:{}", l.window_title)
        },
        l.settings.resolution
    )
}

impl Engine {
    pub fn start(launch: &Launch<'_>, job: &Job) -> Result<Self, String> {
        let io = |e: std::io::Error| e.to_string();
        std::fs::create_dir_all(launch.folder).map_err(io)?;
        let config_path = launch.folder.join("config.toml");
        std::fs::write(&config_path, config(launch)).map_err(io)?;
        let pipe = format!(r"\\.\pipe\otomachi-bench-{}", std::process::id());
        let metrics = launch.folder.join("metrics.jsonl");
        let mut command = Command::new(launch.executable);
        command
            // A measurement stays on the GPU it started on.
            .args([
                "--pipe",
                &pipe,
                "--no-hotkey",
                "--no-gpu-switching",
                "--config",
            ])
            .arg(&config_path)
            .arg("--output-dir")
            .arg(launch.folder.join("clips"))
            .env("OTOMACHI_METRICS", &metrics)
            .envs(launch.environment.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if !launch.settings.audio {
            command.arg("--no-audio");
        }
        let child = command
            .spawn()
            .map_err(|e| format!("cannot start the engine: {e}"))?;
        job.adopt(&child).map_err(|e| e.to_string())?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(io)?;
        Ok(Self {
            child,
            pipe,
            runtime,
            sequence: 0,
            metrics,
            log: launch.folder.join("logs").join("engine.log"),
        })
    }

    pub const fn child(&self) -> &Child {
        &self.child
    }

    fn request(&mut self, message_type: MessageType) -> Result<MessageType, String> {
        self.sequence += 1;
        let message = IpcMessage::request(self.sequence, message_type);
        let pipe = self.pipe.clone();
        let exchange = async {
            let mut client = loop {
                match PipeClient::connect(&pipe).await {
                    // The engine is between two pipe instances: try again (the
                    // timeout below bounds the wait).
                    Err(e) if e.to_string().contains("os error 231") => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    other => break other?,
                }
            };
            client.request(&message).await
        };
        let response = self
            .runtime
            .block_on(async { tokio::time::timeout(Duration::from_secs(20), exchange).await })
            .map_err(|_| "the engine did not answer in 20 s".to_string())?
            .map_err(|e| e.to_string())?;
        match response.message_type {
            MessageType::ErrorResponse { message } => Err(message),
            other => Ok(other),
        }
    }

    pub fn status(&mut self) -> Result<EngineStatus, String> {
        match self.request(MessageType::GetEngineStatus)? {
            MessageType::EngineStatusResponse(status) => Ok(status),
            other => Err(format!("unexpected answer: {other:?}")),
        }
    }

    /// Waits until the engine answers and, when it should record, until it has
    /// an encoder running.
    pub fn wait_ready(&mut self, recording: bool) -> Result<EngineStatus, String> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let status = self.status();
            if let Ok(s) = &status
                && (!recording || (s.is_recording && s.encoder.is_some()))
            {
                return status;
            }
            if Instant::now() > deadline {
                return status.and_then(|s| Err(format!("engine not recording: {s:?}")));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// Waits for the first-run encoder probe (ADR-033) to end: it uses the
    /// GPU from another process and would be measured as the engine.
    pub fn wait_probe(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            let encoders = match self.request(MessageType::GetEncoders)? {
                MessageType::EncodersResponse(list) => list,
                other => return Err(format!("unexpected answer: {other:?}")),
            };
            if !encoders.iter().any(|e| e.status == EncoderStatus::Testing) {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err("the encoder probe did not end".into());
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// Saves the replay: the clip's path and how long the request took.
    pub fn save(&mut self, name: &str, seconds: u32) -> Result<(PathBuf, f64), String> {
        let started = Instant::now();
        let response = self.request(MessageType::SaveReplay {
            name: name.to_string(),
            duration_seconds: seconds,
            source: "ui".to_string(),
        })?;
        let millis = started.elapsed().as_secs_f64() * 1000.0;
        match response {
            MessageType::ReplaySaved { path, .. } => Ok((PathBuf::from(path), millis)),
            other => Err(format!("unexpected answer: {other:?}")),
        }
    }

    pub fn shutdown(mut self) {
        let _ = self.request(MessageType::ShutdownEngine);
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
