//! The engine's command line.

use std::path::PathBuf;

use otomachi_ipc::transport::DEFAULT_PIPE_NAME;
use otomachi_storage::default_config_path;

use crate::gpu::Role;

pub(super) struct Args {
    pub(super) pipe_name: String,
    /// `--output-dir`; overrides the config file for this session.
    pub(super) output_dir: Option<PathBuf>,
    pub(super) autostart: bool,
    /// `--source` (`monitor:N` or `window:TITLE`); overrides the config file for this session.
    pub(super) source: Option<String>,
    /// Use the simulated ticker instead of the real WGC + Media Foundation pipeline.
    pub(super) simulated: bool,
    /// Global save hotkey override; `None` uses `EngineConfig::hotkey_save`.
    pub(super) hotkey: Option<String>,
    /// Disable the global save hotkey.
    pub(super) no_hotkey: bool,
    /// `--config`; default `%APPDATA%\OtomachiClips\config.toml`.
    pub(super) config_path: PathBuf,
    pub(super) no_audio: bool,
    pub(super) allow_software_encoder: bool,
    /// `--diagnose-encoders`: test every encoder route, print the report, exit.
    pub(super) diagnose_encoders: bool,
    /// `--diagnose-gpus`: print how this PC's GPUs and screens are wired and
    /// what each GPU can do, then exit (ADR-054).
    pub(super) diagnose_gpus: bool,
    /// `--probe-encoders <JSON>`: be the capability probe process (ADR-033).
    pub(super) probe_encoders: Option<String>,
    /// `--no-gpu-switching`: record on this process's GPU only.
    pub(super) no_gpu_switching: bool,
    /// `--capture-adapter`: `default`, `power-saving` or `high-performance`,
    /// the GPU that captures and encodes whatever this process's default is
    /// (ADR-054). For measuring.
    pub(super) capture_adapter: Option<String>,
    /// `--gpu-role`: set by the supervisor, which started this engine (ADR-053).
    pub(super) gpu_role: Option<Role>,
    /// `--gpu-blocked <WHY>`: set by the supervisor once the high-performance
    /// GPU has failed.
    pub(super) gpu_blocked: Option<String>,
}

fn print_help() {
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
         --no-gpu-switching    On a PC with two GPUs, do not change which one records\n    \
         --capture-adapter <G> default | power-saving | high-performance: the GPU that records, for measuring\n    \
         --diagnose-encoders   Test every encoder route on this PC, print a report and exit\n    \
         --diagnose-gpus       Show how this PC's GPUs and screens are wired and what each GPU does, and exit\n    \
         -h, --help           Print this help",
        env!("CARGO_PKG_VERSION")
    );
}

impl Default for Args {
    fn default() -> Self {
        Self {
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
            diagnose_gpus: false,
            probe_encoders: None,
            no_gpu_switching: false,
            capture_adapter: None,
            gpu_role: None,
            gpu_blocked: None,
        }
    }
}

/// `given` is the command line without the program's own name.
pub(super) fn parse_args(mut given: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut args = Args::default();
    let value = |given: &mut dyn Iterator<Item = String>, of: &str| {
        given.next().ok_or_else(|| format!("{of} requires a value"))
    };

    while let Some(arg) = given.next() {
        match arg.as_str() {
            "--pipe" => args.pipe_name = value(&mut given, "--pipe")?,
            "--output-dir" => {
                args.output_dir = Some(PathBuf::from(value(&mut given, "--output-dir")?));
            }
            "--no-autostart" => args.autostart = false,
            "--source" => args.source = Some(value(&mut given, "--source")?),
            "--simulated" => args.simulated = true,
            "--hotkey" => args.hotkey = Some(value(&mut given, "--hotkey")?),
            "--no-hotkey" => args.no_hotkey = true,
            "--config" => args.config_path = PathBuf::from(value(&mut given, "--config")?),
            "--no-audio" => args.no_audio = true,
            "--allow-software-encoder" => args.allow_software_encoder = true,
            "--no-gpu-switching" => args.no_gpu_switching = true,
            "--capture-adapter" => {
                let choice = value(&mut given, "--capture-adapter")?;
                if !["default", "power-saving", "high-performance"].contains(&choice.as_str()) {
                    return Err(format!("unknown --capture-adapter: {choice}"));
                }
                args.capture_adapter = Some(choice);
            }
            "--diagnose-encoders" => args.diagnose_encoders = true,
            "--diagnose-gpus" => args.diagnose_gpus = true,
            // Started by the engine itself, not by people: left out of the help.
            "--probe-encoders" => {
                args.probe_encoders = Some(value(&mut given, "--probe-encoders")?);
            }
            // Given by the supervisor: left out of the help too.
            "--gpu-role" => {
                let role = value(&mut given, "--gpu-role")?;
                args.gpu_role = Some(Role::parse(&role).ok_or("unknown --gpu-role")?);
            }
            "--gpu-blocked" => args.gpu_blocked = Some(value(&mut given, "--gpu-blocked")?),
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    Ok(args)
}
