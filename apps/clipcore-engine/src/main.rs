//! ClipCore engine process.
//!
//! Runs the capture/replay service and exposes it to the desktop app over a
//! Windows Named Pipe (`\\.\pipe\clipcore-engine` by default).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clipcore_common::EngineConfig;
use clipcore_engine::pipeline::{PipelineConfig, parse_source, resolve_source, spawn_pipeline};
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
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        pipe_name: DEFAULT_PIPE_NAME.to_string(),
        output_dir: default_clip_dir(),
        autostart: true,
        source: "monitor:0".to_string(),
        simulated: false,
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
    let (fps, bitrate_kbps) = (config.target_fps, config.target_bitrate_kbps);
    let mut service = EngineService::new(config, &args.output_dir)?;
    if !args.simulated {
        service.set_real_pipeline(&args.source);
    }
    if args.autostart {
        service.start_replay()?;
    }

    let service = Arc::new(Mutex::new(service));

    // Real pipeline (default) or simulated 30 Hz ticker (`--simulated`).
    let mut pipeline = None;
    if args.simulated {
        let ticker_service = Arc::clone(&service);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(33));
            loop {
                interval.tick().await;
                let mut guard = ticker_service.lock().await;
                guard.record_tick();
            }
        });
    } else {
        let source = resolve_source(parse_source(&args.source)?)?;
        info!(?source, fps, bitrate_kbps, "starting real capture pipeline");
        let (tx, mut rx) = tokio::sync::mpsc::channel(512);
        pipeline = Some(spawn_pipeline(
            PipelineConfig {
                source,
                fps,
                bitrate_kbps,
            },
            tx,
        ));
        let consumer = Arc::clone(&service);
        tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                consumer.lock().await.handle_pipeline_event(event);
            }
        });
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

    if let Some(mut handle) = pipeline {
        let stats = handle.stats();
        handle.stop();
        info!(stats = ?stats.snapshot(), "pipeline stopped");
    }

    warn!("engine stopped");
    Ok(())
}
