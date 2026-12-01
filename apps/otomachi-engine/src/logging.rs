//! The engine's log: `<config dir>/logs/engine.log`, keeping the runs before
//! it so that a report still has the one that failed (ADR-050).

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tracing::warn;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Files kept: the current one and `engine.log.1` (the newest) to `.9`.
const KEPT: usize = 10;
/// A file this big is set aside and a new one started: 20 MB in all.
const MAX_BYTES: u64 = 2 * 1024 * 1024;

fn numbered(path: &Path, n: usize) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{n}"));
    PathBuf::from(name)
}

/// Makes room for a new `path`: it becomes `.1`, `.1` becomes `.2`, and the
/// oldest is lost.
fn set_aside(path: &Path) -> io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    for n in (1..KEPT - 1).rev() {
        // A hole in the sequence, or a file something else holds open.
        let _ = fs::rename(numbered(path, n), numbered(path, n + 1));
    }
    fs::rename(path, numbered(path, 1))
}

/// A log file that starts over before passing `limit` bytes.
struct RollingFile {
    path: PathBuf,
    file: File,
    written: u64,
    limit: u64,
}

impl RollingFile {
    /// Sets the previous run's file aside and starts a new one.
    fn start(path: &Path, limit: u64) -> io::Result<Self> {
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        set_aside(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            file: File::create(path)?,
            written: 0,
            limit,
        })
    }
}

impl Write for RollingFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let length = buf.len() as u64;
        // Whole writes only: an event is never split between two files.
        if self.written > 0 && self.written + length > self.limit {
            // If it cannot roll now, it goes on here and tries again later.
            if let Ok(file) = set_aside(&self.path).and_then(|()| File::create(&self.path)) {
                self.file = file;
            }
            self.written = 0;
        }
        self.file.write_all(buf)?;
        self.written += length;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// A panic otherwise reaches only standard error, which nobody sees when the
/// app started the engine.
fn log_panics() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        let thread = std::thread::current();
        tracing::error!(
            thread = thread.name().unwrap_or("unnamed"),
            "the engine panicked: {panic}"
        );
        previous(panic);
    }));
}

/// Logs to stdout and to `<config dir>/logs/engine.log`, panics included;
/// returns the log path.
///
/// A log file that cannot be opened never stops the engine: stdout logging
/// stays and one warning is emitted.
#[must_use]
pub fn init(config_path: &Path) -> PathBuf {
    let log_path = config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("logs")
        .join("engine.log");
    let (file_layer, file_error) = match RollingFile::start(&log_path, MAX_BYTES) {
        Ok(file) => (
            Some(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(Mutex::new(file)),
            ),
            None,
        ),
        Err(err) => (None, Some(err)),
    };

    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with(tracing_subscriber::fmt::layer())
        .with(file_layer)
        .init();
    log_panics();

    if let Some(err) = file_error {
        warn!(path = %log_path.display(), "cannot open engine log file, logging to stdout only: {err}");
    }
    log_path
}

#[cfg(test)]
mod tests;
