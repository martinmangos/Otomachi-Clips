//! The engine process: capture and replay served over a Windows named pipe
//! (`\\.\pipe\otomachi-engine` by default). Both builds of the engine run this
//! ([`crate::gpu`]).

mod args;
#[cfg(windows)]
mod gpu;
#[cfg(windows)]
mod gpu_report;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use otomachi_common::{EngineConfig, LoadOutcome};
use otomachi_replay::Timestamp;
use otomachi_storage::default_clip_dir;
use tokio::sync::{Mutex, Notify};
use tracing::{info, warn};

#[cfg(windows)]
use crate::capabilities::{self, CapabilityState};
use crate::gpu::Role;
#[cfg(windows)]
use crate::gpu::supervisor;
use crate::hotkey::{HotkeyBinding, HotkeyController};
use crate::logging;
use crate::pipeline::{
    PipelineRunner, TaggedEvent, forward_events, parse_dynamic_source, spawn_recovery,
};
use crate::server;
use crate::service::EngineService;
use args::{Args, parse_args};

/// How long ending waits for background work, such as the encoder probe.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);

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
    capabilities::child::run(request)
}

#[cfg(not(windows))]
fn probe_encoders(_request: &str) -> Result<(), Box<dyn std::error::Error>> {
    Err("the encoder probe needs Windows".into())
}

/// The encoder probe's result, kept beside the config. Each build probes its
/// own GPU, so each keeps its own.
#[cfg(windows)]
fn capabilities_path(config_path: &Path, role: Option<Role>) -> PathBuf {
    let path = capabilities::store::path_beside(config_path);
    if role == Some(Role::HighPerformance) {
        return path.with_file_name("encoder-capabilities-gpu.json");
    }
    path
}

#[cfg(not(windows))]
fn capabilities_path(config_path: &Path, _role: Option<Role>) -> PathBuf {
    config_path.with_extension("capabilities")
}

/// Gives the service what is known about this PC's encoders. Returns the cache
/// path when it still has to be measured.
#[cfg(windows)]
fn load_capabilities(service: &mut EngineService, path: PathBuf) -> Option<PathBuf> {
    if let Some(known) = capabilities::cached(&path) {
        service.set_capabilities(CapabilityState::Known(known));
        return None;
    }
    service.set_capabilities(CapabilityState::Probing);
    Some(path)
}

#[cfg(not(windows))]
fn load_capabilities(_service: &mut EngineService, _path: PathBuf) -> Option<PathBuf> {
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
    adapter: Option<otomachi_common::AdapterId>,
) -> Result<Attached, Box<dyn std::error::Error>> {
    let (tx, rx) = tokio::sync::mpsc::channel(512);
    service.attach_capture_runner(Box::new(
        PipelineRunner::new(tx)
            .with_audio(audio)
            .with_allow_software_encoder(allow_software)
            .with_adapter(adapter),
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
    tokio::spawn(crate::pipeline::watch_followed_source(Arc::clone(service)));
}

fn spawn_replay_expiration(service: Arc<Mutex<EngineService>>) {
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(Duration::from_secs(1));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_log = std::time::Instant::now();
        let mut last_sample = last_log;
        loop {
            timer.tick().await;
            let mut service = service.lock().await;
            service.expire_replay(Timestamp::now());
            if tracing::enabled!(tracing::Level::DEBUG)
                && last_log.elapsed() >= Duration::from_secs(15)
            {
                let (video_bytes, audio_bytes, retired_bytes) = service.replay_allocations();
                tracing::debug!(
                    video_bytes,
                    audio_bytes,
                    retired_bytes,
                    "replay allocations"
                );
                last_log = std::time::Instant::now();
            }
            if last_sample.elapsed() >= Duration::from_secs(30) {
                service.log_replay_resources();
                drop(service);
                #[cfg(windows)]
                crate::diagnostics::log_process();
                last_sample = std::time::Instant::now();
            }
        }
    });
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

/// Builds the service as the config and the command line ask.
fn build_service(
    args: &Args,
    config: EngineConfig,
) -> Result<EngineService, otomachi_common::OtomachiError> {
    // Library folder (`clips.db`): `--output-dir` or the default, never the config's
    // `output_dir`, so changing the clips folder does not move the library (ADR-022).
    let output_dir = args.output_dir.clone().unwrap_or_else(default_clip_dir);
    let clips_dir = config.output_dir.clone();
    let mut service = EngineService::new(config, &output_dir)?;
    // Clips go to the configured folder unless `--output-dir` was given.
    if args.output_dir.is_none()
        && let Some(dir) = clips_dir
        && let Err(err) = service.use_output_dir(Some(&dir))
    {
        warn!(dir = %dir.display(), "configured clips folder unavailable, using the library folder: {err}");
    }
    Ok(service)
}

/// One engine from start to end; the code to end the process with.
async fn session(args: Args) -> Result<u8, Box<dyn std::error::Error>> {
    let log_path = logging::init(&args.config_path);

    // Priority: command line > config file > built-in defaults.
    let (config, persist_path) = load_config(&args.config_path);
    let source = args
        .source
        .clone()
        .unwrap_or_else(|| config.capture_source_id.clone());

    info!(
        version = env!("CARGO_PKG_VERSION"),
        log_file = %log_path.display(),
        "starting OtomachiClips engine"
    );

    // How the PC is wired, in the log: a report of a failure then carries it.
    #[cfg(windows)]
    for line in gpu_report::topology() {
        info!("{line}");
    }

    // Before anything is opened: this engine may be on the wrong GPU.
    #[cfg(windows)]
    let chosen = match gpu::choose(&args, config.capture_gpu) {
        Ok(chosen) => chosen,
        Err(code) => return Ok(code),
    };

    let hotkey_combo = args
        .hotkey
        .clone()
        .unwrap_or_else(|| config.hotkey_save.clone());
    // `--no-audio` wins over the config file's `system_audio_enabled`.
    let audio = config.system_audio_enabled && !args.no_audio;
    // `--no-autostart` wins over the config file's `replay_enabled`.
    let autostart = args.autostart && config.replay_enabled;
    let allow_software = config.allow_software_encoder || args.allow_software_encoder;
    let mut service = build_service(&args, config)?;
    service.set_config_path(persist_path);
    info!(output = %service.output_dir().display(), "clips folder");

    // For measuring: the GPU that records, whatever this process's default is.
    #[cfg(windows)]
    let adapter = match args.capture_adapter.as_deref() {
        Some(choice) => gpu::explicit_adapter(choice)?,
        None => chosen.as_ref().and_then(gpu::Chosen::initial_adapter),
    };
    #[cfg(not(windows))]
    let adapter = None;
    // Real pipeline (default): the service owns it; its events come back over `events`.
    let attached = if args.simulated {
        Attached::default()
    } else {
        attach_pipeline(&mut service, &source, &args, audio, allow_software, adapter)?
    };
    #[cfg(windows)]
    if let Some(chosen) = &chosen {
        chosen.describe_to(&mut service);
    }
    // Before the first pipeline, so a stored result guides it.
    let unmeasured = if args.simulated {
        None
    } else {
        let path = capabilities_path(&args.config_path, args.gpu_role);
        load_capabilities(&mut service, path)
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
    spawn_replay_expiration(Arc::clone(&service));
    #[cfg(windows)]
    let _power =
        (!args.simulated).then(|| crate::power::PowerRegistration::start(Arc::clone(&service)));

    let shutdown = Arc::new(Notify::new());
    let server_future =
        server::run_server(&args.pipe_name, Arc::clone(&service), Arc::clone(&shutdown));
    tokio::pin!(server_future);
    // Ends only on a PC where another build of the engine should take over.
    #[cfg(windows)]
    let handover = gpu::handover(chosen, Arc::clone(&service));
    #[cfg(not(windows))]
    let handover = std::future::pending::<u8>();
    tokio::pin!(handover);

    let mut code = 0;
    tokio::select! {
        result = &mut server_future => {
            result?;
        }
        _ = tokio::signal::ctrl_c() => {
            info!("shutdown requested");
        }
        _ = shutdown.notified() => {}
        next = &mut handover => code = next,
    }

    EngineService::close_saves(&service).await;
    service.lock().await.shutdown_capture();
    warn!(code, "engine stopped");
    Ok(code)
}

fn run() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let given: Vec<OsString> = std::env::args_os().skip(1).collect();
    let words = given.iter().map(|a| a.to_string_lossy().into_owned());
    let args = parse_args(words).map_err(|message| {
        eprintln!("error: {message}\nTry `otomachi-engine --help`.");
        message
    })?;

    // Before logging starts: standard output belongs to the probe and the report.
    if let Some(request) = &args.probe_encoders {
        probe_encoders(request)?;
        return Ok(ExitCode::SUCCESS);
    }
    if args.diagnose_encoders {
        diagnose_encoders()?;
        return Ok(ExitCode::SUCCESS);
    }
    #[cfg(windows)]
    if args.diagnose_gpus {
        println!("{}", gpu_report::report());
        return Ok(ExitCode::SUCCESS);
    }
    #[cfg(windows)]
    if args.gpu_role.is_none()
        && !args.no_gpu_switching
        && !args.simulated
        && let Some(other) = supervisor::available()
    {
        return Ok(supervisor::run(&args.pipe_name, &other, &given));
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        // Capture and encoding have their own threads. IPC and timers share
        // these workers while file I/O during a save can occupy one of them.
        .worker_threads(2)
        .enable_all()
        .build()?;
    let code = runtime.block_on(session(args));
    runtime.shutdown_timeout(SHUTDOWN_WAIT);
    Ok(ExitCode::from(code?))
}

/// What both builds of the engine run.
pub fn main() -> ExitCode {
    run().unwrap_or_else(|error| {
        eprintln!("Error: {error:?}");
        ExitCode::FAILURE
    })
}
