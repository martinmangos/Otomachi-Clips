//! ClipCore engine process.
//!
//! Runs the capture/replay service and exposes it to the desktop app over a
//! Windows Named Pipe (`\\.\pipe\clipcore-engine` by default).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clipcore_common::EngineConfig;
use clipcore_engine::pipeline::{PipelineRunner, forward_events};
use clipcore_engine::server;
use clipcore_engine::service::EngineService;
use clipcore_ipc::transport::DEFAULT_PIPE_NAME;
use clipcore_storage::default_clip_dir;
use tokio::sync::Mutex;
use tracing::{info, warn};

struct Args {
    pipe_name: String,
    output_dir: PathBuf,
    autostart: bool,
    /// Capture source spec: `monitor:N` or `window:TITLE`.
    source: String,
    /// Use the simulated ticker instead of the real WGC + Media Foundation pipeline.
    simulated: bool,
    no_audio: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        pipe_name: DEFAULT_PIPE_NAME.to_string(),
        output_dir: default_clip_dir(),
        autostart: true,
        source: "monitor:0".to_string(),
        simulated: false,
        no_audio: false,
    };

    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--pipe" => {
                args.pipe_name = iter.next().ok_or("--pipe requires a value")?;
            }
            "--output-dir" => {
                args.output_dir =
                    PathBuf::from(iter.next().ok_or("--output-dir requires a value")?);
            }
            "--no-autostart" => args.autostart = false,
            "--source" => {
                args.source = iter.next().ok_or("--source requires a value")?;
            }
            "--simulated" => args.simulated = true,
            "--no-audio" => args.no_audio = true,
            "--help" | "-h" => {
                println!(
                    "clipcore-engine {}\n\n\
                     USAGE:\n    clipcore-engine [OPTIONS]\n\n\
                     OPTIONS:\n    \
                     --pipe <NAME>         Named Pipe name (default: {DEFAULT_PIPE_NAME})\n    \
                     --output-dir <PATH>   Clip library directory (default: %USERPROFILE%\\Videos\\ClipCore)\n    \
                     --no-autostart        Do not start replay capture on launch\n    \
                     --source <SRC>        Capture source: monitor:N | window:TITLE (default: monitor:0)\n    \
                     --simulated           Use the simulated packet ticker (no real capture/encode)\n    \
                     --no-audio            Do not capture system audio (video-only MP4 clips)\n    \
                     -h, --help            Print this help",
                    env!("CARGO_PKG_VERSION")
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    Ok(args)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args = parse_args().map_err(|message| {
        eprintln!("error: {message}\nTry `clipcore-engine --help`.");
        message
    })?;

    info!(
        version = env!("CARGO_PKG_VERSION"),
        output = %args.output_dir.display(),
        "starting ClipCore engine"
    );

    let config = EngineConfig::default();
    let mut service = EngineService::new(config, &args.output_dir)?;

    // Real pipeline (default): the service owns it; its events come back over `events`.
    let mut events = None;
    if !args.simulated {
        let (tx, rx) = tokio::sync::mpsc::channel(512);
        service.attach_capture_runner(Box::new(PipelineRunner::new(tx).with_audio(!args.no_audio)));
        service.set_source(&args.source)?;
        events = Some(rx);
    }
    if args.autostart {
        service.start_replay()?;
    }

    let service = Arc::new(Mutex::new(service));

    // Real pipeline (default) or simulated 30 Hz ticker (`--simulated`).
    match events {
        Some(rx) => {
            tokio::spawn(forward_events(rx, Arc::clone(&service)));
        }
        None => {
            let ticker_service = Arc::clone(&service);
            tokio::spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_millis(33));
                loop {
                    interval.tick().await;
                    let mut guard = ticker_service.lock().await;
                    guard.record_tick();
                }
            });
        }
    }

    let server_future = server::run_server(&args.pipe_name, Arc::clone(&service));
    tokio::pin!(server_future);

    tokio::select! {
        result = &mut server_future => {
            result?;
        }
        _ = tokio::signal::ctrl_c() => {
            info!("shutdown requested");
        }
    }

    service.lock().await.shutdown_capture();
    warn!("engine stopped");
    Ok(())
}
