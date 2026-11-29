//! OtomachiClips engine process.
//!
//! Runs the capture/replay service and exposes it to the desktop app over a
//! Windows Named Pipe (`\\.\pipe\otomachi-engine` by default).

#[cfg(all(windows, feature = "bench-high-performance-gpu"))]
#[allow(unsafe_code, reason = "exported symbols are `no_mangle`")]
mod high_performance;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use otomachi_common::{EngineConfig, LoadOutcome};
#[cfg(windows)]
use otomachi_engine::capabilities::{self, CapabilityState};
use otomachi_engine::hotkey::{HotkeyBinding, HotkeyController};
use otomachi_engine::pipeline::{
    PipelineRunner, TaggedEvent, forward_events, parse_dynamic_source, spawn_recovery,
};
use otomachi_engine::server;
use otomachi_engine::service::EngineService;
use otomachi_ipc::transport::DEFAULT_PIPE_NAME;
use otomachi_storage::{default_clip_dir, default_config_path};
use tokio::sync::{Mutex, Notify};
use tracing::{info, warn};

struct Args {
    pipe_name: String,
    /// `--output-dir`; overrides the config file for this session.
    output_dir: Option<PathBuf>,
    autostart: bool,
    /// `--source` (`monitor:N` or `window:TITLE`); overrides the config file for this session.
    source: Option<String>,
    /// Use the simulated ticker instead of the real WGC + Media Foundation pipeline.
    simulated: bool,
    /// Global save hotkey override; `None` uses `EngineConfig::hotkey_save`.
    hotkey: Option<String>,
    /// Disable the global save hotkey.
    no_hotkey: bool,
    /// `--config`; default `%APPDATA%\OtomachiClips\config.toml`.
    config_path: PathBuf,
    no_audio: bool,
    allow_software_encoder: bool,
    /// `--diagnose-encoders`: test every encoder route, print the report, exit.
    diagnose_encoders: bool,
    /// `--probe-encoders <JSON>`: be the capability probe process (ADR-033).
    probe_encoders: Option<String>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        pipe_name: DEFAULT_PIPE_NAME.to_string(),
        output_dir: None,
        autostart: true,
        source: None,
        simulated: false,
        hotkey: None,
        no_hotkey: false,
        config_path: default_config_path(),
        no_audio: false,
        allow_software_encoder: false,
        diagnose_encoders: false,
        probe_encoders: None,
    };

    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--pipe" => {
                args.pipe_name = iter.next().ok_or("--pipe requires a value")?;
            }
            "--output-dir" => {
                args.output_dir = Some(PathBuf::from(
                    iter.next().ok_or("--output-dir requires a value")?,
                ));
            }
            "--no-autostart" => args.autostart = false,
            "--source" => {
                args.source = Some(iter.next().ok_or("--source requires a value")?);
            }
            "--simulated" => args.simulated = true,
            "--hotkey" => {
                args.hotkey = Some(iter.next().ok_or("--hotkey requires a value")?);
            }
            "--no-hotkey" => args.no_hotkey = true,
            "--config" => {
                args.config_path = PathBuf::from(iter.next().ok_or("--config requires a value")?);
            }
            "--no-audio" => args.no_audio = true,
            "--allow-software-encoder" => args.allow_software_encoder = true,
            "--diagnose-encoders" => args.diagnose_encoders = true,
            // Started by the engine itself, not by people: left out of the help.
            "--probe-encoders" => {
                args.probe_encoders = Some(iter.next().ok_or("--probe-encoders requires a value")?);
            }
            "--help" | "-h" => {
                println!(
                    "otomachi-engine {}\n\n\
                     USAGE:\n    otomachi-engine [OPTIONS]\n\n\
                     OPTIONS:\n    \
                     --pipe <NAME>         Named Pipe name (default: {DEFAULT_PIPE_NAME})\n    \
                     --output-dir <PATH>   Clip library directory (default: config file, else %USERPROFILE%\\Videos\\OtomachiClips)\n    \
                     --no-autostart        Do not start replay capture on launch\n    \
                     --source <SRC>        Capture source: primary | monitor:N | auto | process:EXE | window:TITLE (default: config file, else primary)\n    \
                     --simulated           Use the simulated packet ticker (no real capture/encode)\n    \
                     --hotkey <COMBO>      Global save-replay hotkey, e.g. Ctrl+Shift+F9 (default: config)\n    \
                     --no-hotkey           Do not register the global save-replay hotkey\n    \
                     --config <PATH>       Engine config file (default: %APPDATA%\\OtomachiClips\\config.toml)\n    \
                     --no-audio            Do not capture system audio (video-only MP4 clips)\n    \
                     --allow-software-encoder  Accept the CPU H.264 encoder if no hardware encoder works (default: fail)\n    \
                     --diagnose-encoders   Test every encoder route on this PC, print a report and exit\n    \
                     -h, --help           Print this help",
                    env!("CARGO_PKG_VERSION")
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    Ok(args)
}

/// Prints what every encoder route does on this PC (ADR-031). Testers send
/// this report: it is how hardware gets verified.
#[cfg(windows)]
fn diagnose_encoders() -> Result<(), Box<dyn std::error::Error>> {
    println!("Probando los codificadores; tarda alrededor de un minuto...");
    let report = otomachi_encoder_win::diagnose(&otomachi_encoder_win::DiagnoseOptions::default())?;
    println!("{report}");
    Ok(())
}

#[cfg(not(windows))]
fn diagnose_encoders() -> Result<(), Box<dyn std::error::Error>> {
    Err("encoder diagnostics need Windows".into())
}

#[cfg(windows)]
fn probe_encoders(request: &str) -> Result<(), Box<dyn std::error::Error>> {
    otomachi_engine::capabilities::child::run(request)
}

#[cfg(not(windows))]
fn probe_encoders(_request: &str) -> Result<(), Box<dyn std::error::Error>> {
    Err("the encoder probe needs Windows".into())
}

/// Gives the service what is known about this PC's encoders. Returns the cache
/// path when it still has to be measured.
#[cfg(windows)]
fn load_capabilities(service: &mut EngineService, config_path: &Path) -> Option<PathBuf> {
    let path = capabilities::store::path_beside(config_path);
    if let Some(known) = capabilities::cached(&path) {
        service.set_capabilities(CapabilityState::Known(known));
        return None;
    }
    service.set_capabilities(CapabilityState::Probing);
    Some(path)
}

#[cfg(not(windows))]
fn load_capabilities(_service: &mut EngineService, _config_path: &Path) -> Option<PathBuf> {
    None
}

/// Measures this PC in the background: recording does not wait for it.
fn spawn_capability_probe(path: PathBuf, service: &Arc<Mutex<EngineService>>) {
    #[cfg(windows)]
    {
        let service = Arc::clone(service);
        tokio::spawn(async move {
            info!("measuring this PC's encoders");
            let found = tokio::task::spawn_blocking(move || capabilities::detect(&path)).await;
            let state = match found {
                Ok(Some(found)) => {
                    info!(codecs = ?found.codecs, crashed = found.crashed.len(), "encoders measured");
                    CapabilityState::Known(found)
                }
                _ => CapabilityState::Unknown,
            };
            service.lock().await.set_capabilities(state);
        });
    }
    #[cfg(not(windows))]
    let _ = (path, service);
}

/// What attaching the real pipeline left to do once the service is shared.
#[derive(Default)]
struct Attached {
    /// Events of the pipeline; `None` in simulated mode.
    events: Option<tokio::sync::mpsc::Receiver<TaggedEvent>>,
    /// A dynamic source that is not available yet, and why.
    pending_source: Option<(String, String)>,
}

/// Gives the service the real pipeline and starts it on `source`.
fn attach_pipeline(
    service: &mut EngineService,
    source: &str,
    args: &Args,
    audio: bool,
    allow_software: bool,
) -> Result<Attached, Box<dyn std::error::Error>> {
    let (tx, rx) = tokio::sync::mpsc::channel(512);
    service.attach_capture_runner(Box::new(
        PipelineRunner::new(tx)
            .with_audio(audio)
            .with_allow_software_encoder(allow_software),
    ));
    let mut pending_source = None;
    match service.set_source(source) {
        Ok(()) => {}
        // A game that is not running yet stays configured and is awaited.
        Err(err) if parse_dynamic_source(source).is_some() => {
            warn!(%source, "capture source not available yet, waiting for it: {err}");
            pending_source = Some((source.to_string(), err.to_string()));
        }
        // A bad source from the config file must not stop the engine.
        Err(err) if args.source.is_none() => {
            warn!(%source, "configured capture source unavailable, using the primary monitor: {err}");
            service.set_source("primary")?;
        }
        Err(err) => return Err(err.into()),
    }
    Ok(Attached {
        events: Some(rx),
        pending_source,
    })
}

/// Global save hotkey: works with a game focused and no dashboard open. If the
/// combo is invalid or taken, the warning is logged and the engine runs without
/// it; it can still be set later with `UpdateSettings`.
async fn attach_hotkey(service: &Arc<Mutex<EngineService>>, args: &Args, combo: &str) {
    let mut hotkey = HotkeyController::new(service);
    if args.no_hotkey {
        info!("global save hotkey disabled (--no-hotkey)");
    } else if let Err(err) = hotkey.rebind(combo) {
        warn!(%err, "global save hotkey disabled");
    }
    service.lock().await.set_hotkey_binding(Box::new(hotkey));
}

/// Feeds the service from the real pipeline, or from the simulated 30 Hz ticker
/// (`--simulated`).
fn spawn_packet_source(
    events: Option<tokio::sync::mpsc::Receiver<TaggedEvent>>,
    service: &Arc<Mutex<EngineService>>,
) {
    let Some(events) = events else {
        let ticker_service = Arc::clone(service);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(33));
            loop {
                interval.tick().await;
                ticker_service.lock().await.record_tick();
            }
        });
        return;
    };
    tokio::spawn(forward_events(events, Arc::clone(service)));
    #[cfg(windows)]
    tokio::spawn(otomachi_engine::pipeline::watch_followed_source(
        Arc::clone(service),
    ));
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args().map_err(|message| {
        eprintln!("error: {message}\nTry `otomachi-engine --help`.");
        message
    })?;

    // Before logging starts: standard output belongs to the probe and the report.
    if let Some(request) = &args.probe_encoders {
        return probe_encoders(request);
    }
    if args.diagnose_encoders {
        return diagnose_encoders();
    }

    let log_path = init_logging(&args.config_path);

    // Priority: command line > config file > built-in defaults.
    let (config, persist_path) = load_config(&args.config_path);
    // Library folder (`clips.db`): `--output-dir` or the default, never the config's
    // `output_dir`, so changing the clips folder does not move the library (ADR-022).
    let output_dir = args.output_dir.clone().unwrap_or_else(default_clip_dir);
    let source = args
        .source
        .clone()
        .unwrap_or_else(|| config.capture_source_id.clone());

    info!(
        version = env!("CARGO_PKG_VERSION"),
        output = %output_dir.display(),
        log_file = %log_path.display(),
        "starting OtomachiClips engine"
    );

    let hotkey_combo = args
        .hotkey
        .clone()
        .unwrap_or_else(|| config.hotkey_save.clone());
    // `--no-audio` wins over the config file's `system_audio_enabled`.
    let audio = config.system_audio_enabled && !args.no_audio;
    // `--no-autostart` wins over the config file's `replay_enabled`.
    let autostart = args.autostart && config.replay_enabled;
    let clips_dir = config.output_dir.clone();
    let allow_software = config.allow_software_encoder || args.allow_software_encoder;
    let mut service = EngineService::new(config, &output_dir)?;
    service.set_config_path(persist_path);
    // Clips go to the configured folder unless `--output-dir` was given.
    if args.output_dir.is_none()
        && let Some(dir) = clips_dir
        && let Err(err) = service.use_output_dir(Some(&dir))
    {
        warn!(dir = %dir.display(), "configured clips folder unavailable, using the library folder: {err}");
    }

    // Real pipeline (default): the service owns it; its events come back over `events`.
    let attached = if args.simulated {
        Attached::default()
    } else {
        attach_pipeline(&mut service, &source, &args, audio, allow_software)?
    };
    // Before the first pipeline, so a stored result guides it.
    let unmeasured = if args.simulated {
        None
    } else {
        load_capabilities(&mut service, &args.config_path)
    };
    if autostart {
        service.start_replay()?;
    }

    let retry = attached
        .pending_source
        .and_then(|(spec, reason)| service.wait_for_source(&spec, &reason));
    let service = Arc::new(Mutex::new(service));
    if let Some(retry) = retry {
        spawn_recovery(Arc::clone(&service), retry);
    }

    attach_hotkey(&service, &args, &hotkey_combo).await;
    if let Some(path) = unmeasured {
        spawn_capability_probe(path, &service);
    }

    spawn_packet_source(attached.events, &service);

    let shutdown = Arc::new(Notify::new());
    let server_future =
        server::run_server(&args.pipe_name, Arc::clone(&service), Arc::clone(&shutdown));
    tokio::pin!(server_future);

    tokio::select! {
        result = &mut server_future => {
            result?;
        }
        _ = tokio::signal::ctrl_c() => {
            info!("shutdown requested");
        }
        _ = shutdown.notified() => {}
    }

    service.lock().await.shutdown_capture();
    warn!("engine stopped");
    Ok(())
}

/// Logs to stdout and to `<config dir>/logs/engine.log`; returns the log path.
///
/// The previous run's log is kept as `engine.log.1`. A log file that cannot
/// be opened never stops the engine: stdout logging stays and one warning is
/// emitted.
fn init_logging(config_path: &Path) -> PathBuf {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let log_path = config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("logs")
        .join("engine.log");
    let file = (|| {
        let dir = log_path.parent().expect("log path has a parent");
        std::fs::create_dir_all(dir)?;
        // shortcut: no size cap within a run, add rotation if logs grow large in long sessions
        if log_path.exists() {
            std::fs::rename(&log_path, dir.join("engine.log.1"))?;
        }
        std::fs::File::create(&log_path)
    })();
    let (file_layer, file_error) = match file {
        Ok(file) => (
            Some(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(std::sync::Mutex::new(file)),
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

    if let Some(err) = file_error {
        warn!(path = %log_path.display(), "cannot open engine log file, logging to stdout only: {err}");
    }
    log_path
}

/// Reads the engine config file and returns the path IPC changes are saved to.
///
/// A file that cannot be read is not overwritten later, so saving is disabled
/// (`None`) in that case. Corrupt files are moved aside by the loader.
fn load_config(path: &Path) -> (EngineConfig, Option<PathBuf>) {
    match EngineConfig::load_or_default(path) {
        Ok((config, LoadOutcome::Loaded)) => {
            info!(config = %path.display(), "engine config loaded");
            (config, Some(path.to_path_buf()))
        }
        Ok((config, LoadOutcome::Missing)) => {
            info!(config = %path.display(), "no engine config file, using defaults");
            (config, Some(path.to_path_buf()))
        }
        Ok((config, LoadOutcome::Recovered { backup, reason })) => {
            warn!(
                config = %path.display(),
                backup = %backup.display(),
                "invalid engine config moved aside, using defaults: {reason}"
            );
            (config, Some(path.to_path_buf()))
        }
        Err(err) => {
            warn!(config = %path.display(), "cannot read engine config, using defaults without saving: {err}");
            (EngineConfig::default(), None)
        }
    }
}
