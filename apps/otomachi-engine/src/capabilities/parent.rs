//! Runs the probe process and survives it: a route that closes the process is
//! remembered and the rest is probed by a new one.

use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use tracing::{info, warn};

use super::protocol::{CodecRecord, CrashedRoute, ProbeLine, ProbeRequest};
use super::{CODECS, Capabilities};

/// Longest silence of the probe: one route takes a few seconds.
const SILENCE_LIMIT: Duration = Duration::from_secs(30);
/// Probe processes started at most; each retry removes one route or codec.
const MAX_PROCESSES: usize = 8;
/// `CREATE_NO_WINDOW`.
const NO_WINDOW: u32 = 0x0800_0000;

/// What has been learned so far, across probe processes.
pub(crate) struct Collector {
    pending: Vec<String>,
    result: Capabilities,
    /// The route the current process is in.
    trying: Option<CrashedRoute>,
}

impl Collector {
    pub(crate) fn new() -> Self {
        Self {
            pending: CODECS.iter().map(|c| c.as_str().to_string()).collect(),
            result: Capabilities::default(),
            trying: None,
        }
    }

    /// What the next process must do.
    pub(crate) fn request(&self) -> ProbeRequest {
        ProbeRequest {
            codecs: self.pending.clone(),
            skip: self.result.crashed.clone(),
        }
    }

    pub(crate) fn done(&self) -> bool {
        self.pending.is_empty()
    }

    fn finish_codec(&mut self, record: CodecRecord) {
        self.pending.retain(|c| *c != record.codec);
        self.result.codecs.push(record);
    }

    pub(crate) fn line(&mut self, line: ProbeLine) {
        match line {
            ProbeLine::Trying { codec, route } => {
                self.trying = Some(CrashedRoute { codec, route });
            }
            ProbeLine::Codec(record) => {
                self.trying = None;
                self.finish_codec(record);
            }
            ProbeLine::Finished => {}
        }
    }

    /// The process ended. With codecs left, blames the route it was in, or the
    /// next codec when it never got to one, so that every retry makes progress.
    pub(crate) fn process_ended(&mut self) {
        if let Some(crashed) = self.trying.take() {
            warn!(
                codec = %crashed.codec,
                mft = %crashed.route.backend,
                "the encoder probe process ended inside this route; it will be skipped"
            );
            self.result.crashed.push(crashed);
        } else if let Some(codec) = self.pending.first().cloned() {
            self.finish_codec(CodecRecord {
                codec,
                best: None,
                pixels_per_second: None,
                error: Some("the probe process ended unexpectedly".into()),
            });
        }
    }

    pub(crate) fn into_result(self) -> Option<Capabilities> {
        self.done().then_some(self.result)
    }
}

/// Starts one probe process and feeds its lines to `collector` until it ends.
fn run_process(executable: &Path, collector: &mut Collector) -> std::io::Result<()> {
    let request = serde_json::to_string(&collector.request())?;
    let mut child = Command::new(executable)
        .arg("--probe-encoders")
        .arg(request)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(NO_WINDOW)
        .spawn()?;
    let Some(stdout) = child.stdout.take() else {
        return Err(std::io::Error::other("no probe output"));
    };
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    loop {
        match rx.recv_timeout(SILENCE_LIMIT) {
            // Anything a driver prints on its own is not a probe line.
            Ok(text) => {
                if let Ok(line) = serde_json::from_str(&text) {
                    collector.line(line);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                warn!("the encoder probe stopped answering; ending it");
                break;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    // Ends a hung probe; a finished one is just reaped.
    let _ = child.kill();
    let status = child.wait()?;
    info!(%status, "encoder probe process ended");
    drop(rx);
    let _ = reader.join();
    Ok(())
}

/// Probes every codec with `executable` (the engine itself). `None` when the
/// probe cannot be run at all.
pub(crate) fn run(executable: &Path) -> Option<Capabilities> {
    let mut collector = Collector::new();
    for _ in 0..MAX_PROCESSES {
        if let Err(error) = run_process(executable, &mut collector) {
            warn!(%error, "cannot run the encoder probe");
            return None;
        }
        if collector.done() {
            break;
        }
        collector.process_ended();
        if collector.done() {
            break;
        }
    }
    collector.into_result()
}
