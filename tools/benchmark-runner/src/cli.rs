//! Commands: `inventory`, `run`, `soak`, `validate` and `report`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::counters::GpuCounters;
use crate::process::Job;
use crate::report::{self, Results};
use crate::scenario::{Condition, Load, Scenario};
use crate::stats::Random;
use crate::trial::Plan;
use crate::workload::{self, Workload};
use crate::{clip, inventory};

const HELP: &str = "otomachi-bench inventory
otomachi-bench run <scenario.toml> --out <folder> [options]
    --engine <exe>            engine under test (D, B); default target/release
    --previous-engine <exe>   engine for condition C
    --high-performance-engine <exe>
                              engine for HighAll and Split, built with the
                              bench-high-performance-gpu feature (ADR-045)
    --workload <exe>          default target/release/gpu-workload.exe
    --repetitions <n>         override the scenario
    --env KEY=VALUE           extra environment of the engine under test (repeatable)
    --external \"<command>\"  recorder of condition E (tools/compare/obs_driver.py)
    --keep-clips
otomachi-bench soak <scenario.toml> --out <folder> --minutes n [--save-every seconds]
    one long recording: resources over time, periodic clips, stalls; takes
    --engine, --workload, --env and --keep-clips
otomachi-bench validate <clip> --seconds <n> --fps <n>
otomachi-bench report <results.json>
otomachi-bench probe <window title> [--seconds n] [--out path] [--monitor]
    [--no-cursor] [--min-interval-us n] [--frame-log csv]
    [--spawn WIDTHxHEIGHT@FPS] [--iterations n]
    [--adapter minimum-power|high-performance] [--stall-ms n]
    what Windows delivers: frame numbers, repeats, holes (no engine involved)
otomachi-bench hazard [--trials n] [--pool n] [--via copy|convert|unsent]
    [--spawn WIDTHxHEIGHT@FPS] [--adapter minimum-power|high-performance]
    whether Windows reuses a frame it got back while queued GPU work still
    has to read it (ADR-046)
otomachi-bench cursor <still|circle|sweep> <x> <y> <radius> <seconds>
    moves the real cursor, then puts it back

Set OTOMACHI_FFMPEG_DIR if ffmpeg and ffprobe are not on the PATH.";

/// Free space a run needs at most (clips are deleted after validation).
pub const MIN_FREE_BYTES: u64 = 2 << 30;

pub struct RunOptions {
    pub scenario: PathBuf,
    pub out: PathBuf,
    pub engine: PathBuf,
    previous: Option<PathBuf>,
    high_performance: Option<PathBuf>,
    pub workload: PathBuf,
    repetitions: Option<u32>,
    pub environment: Vec<(String, String)>,
    pub keep_clips: bool,
    external: Option<Vec<String>>,
}

fn release_exe(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(name)))
        .unwrap_or_else(|| PathBuf::from(name))
}

pub fn parse_run(args: &[String]) -> Result<RunOptions, String> {
    let scenario = args.first().ok_or("run needs a scenario file")?;
    let mut o = RunOptions {
        scenario: scenario.into(),
        out: PathBuf::new(),
        engine: release_exe("otomachi-engine.exe"),
        previous: None,
        high_performance: None,
        workload: release_exe("gpu-workload.exe"),
        repetitions: None,
        environment: Vec::new(),
        keep_clips: false,
        external: None,
    };
    let mut rest = args[1..].iter();
    while let Some(name) = rest.next() {
        if name == "--keep-clips" {
            o.keep_clips = true;
            continue;
        }
        let value = rest.next().ok_or_else(|| format!("{name} needs a value"))?;
        match name.as_str() {
            "--out" => o.out = value.into(),
            "--engine" => o.engine = value.into(),
            "--external" => o.external = Some(crate::external::parse_command(value)?),
            "--previous-engine" => o.previous = Some(value.into()),
            "--high-performance-engine" => o.high_performance = Some(value.into()),
            "--workload" => o.workload = value.into(),
            "--repetitions" => o.repetitions = Some(value.parse().map_err(|_| "bad repetitions")?),
            "--env" => {
                let (k, v) = value.split_once('=').ok_or("--env needs KEY=VALUE")?;
                o.environment.push((k.into(), v.into()));
            }
            other => return Err(format!("unknown option {other}")),
        }
    }
    if o.out.as_os_str().is_empty() {
        return Err("--out is required".into());
    }
    Ok(o)
}

pub fn check_ready(o: &RunOptions) -> Result<(), String> {
    let optional = [o.previous.as_ref(), o.high_performance.as_ref()];
    let missing = [Some(&o.engine), Some(&o.workload)]
        .into_iter()
        .chain(optional)
        .flatten()
        .find(|p| !p.is_file());
    if let Some(path) = missing {
        return Err(format!(
            "not found: {} (build in release first)",
            path.display()
        ));
    }
    for tool in ["ffmpeg", "ffprobe"] {
        std::process::Command::new(clip::tool(tool))
            .arg("-version")
            .output()
            .map_err(|_| format!("{tool} not found: set OTOMACHI_FFMPEG_DIR"))?;
    }
    std::fs::create_dir_all(&o.out).map_err(|e| e.to_string())?;
    match free_space(&o.out) {
        Some(free) if free < MIN_FREE_BYTES => {
            Err(format!("only {} MB free where results go", free >> 20))
        }
        _ => Ok(()),
    }
}

pub fn free_space(folder: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, free: *mut u64, a: *mut u64, b: *mut u64) -> i32;
    }
    // SAFETY: NUL-terminated path and valid out-pointer; the rest may be null.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

/// The GPU load of each scenario load, found once and reused by every trial.
pub fn calibrate(scenario: &Scenario, load: &Load, executable: &Path) -> Result<u32, String> {
    let job = Job::new().map_err(|e| e.to_string())?;
    let title = format!("OtomachiBench-{}", std::process::id());
    let options = workload::Options {
        load,
        title: &title,
        seed: scenario.seed,
        iterations: None,
        calibrate_seconds: scenario.calibrate_seconds,
        max_seconds: scenario.calibrate_seconds + 60,
        frame_log: None,
        timeline: None,
    };
    let workload = Workload::start(executable, &options, &job)?;
    let timeout = Duration::from_secs(scenario.calibrate_seconds + 30);
    let iterations = workload.calibrated(timeout)?;
    let report = workload.finish()?;
    println!(
        "  {}: {iterations} iterations on {}",
        load.name, report.adapter
    );
    Ok(iterations)
}

/// Whether `condition` has the programs it needs.
fn runnable(o: &RunOptions, condition: Condition) -> bool {
    match condition {
        Condition::C => o.previous.is_some(),
        Condition::E => o.external.is_some(),
        c => !c.needs_high_performance_engine() || o.high_performance.is_some(),
    }
}

/// The conditions of one repetition, shuffled with the scenario seed.
fn order(scenario: &Scenario, repetition: u32, o: &RunOptions) -> Vec<Condition> {
    let mut conditions: Vec<Condition> = scenario
        .conditions
        .iter()
        .copied()
        .filter(|c| runnable(o, *c))
        .collect();
    Random::new(scenario.seed + u64::from(repetition)).shuffle(&mut conditions);
    conditions
}

fn save(results: &Results, out: &Path) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(results).map_err(|e| e.to_string())?;
    std::fs::write(out.join("results.json"), json).map_err(|e| e.to_string())?;
    std::fs::write(out.join("report.md"), report::markdown(results)).map_err(|e| e.to_string())
}

fn run_trials(o: &RunOptions, results: &mut Results) -> Result<(), String> {
    let gpu = GpuCounters::new()?;
    let scenario = results.scenario.clone();
    for repetition in 1..=scenario.repetitions {
        for load in &scenario.loads {
            for condition in order(&scenario, repetition, o) {
                let engine = match condition {
                    Condition::A | Condition::E => None,
                    Condition::C => o.previous.clone(),
                    Condition::B
                    | Condition::D
                    | Condition::Acquire
                    | Condition::Retain
                    | Condition::Convert
                    | Condition::Prepared
                    | Condition::Still
                    | Condition::Wide
                    | Condition::Dense
                    | Condition::Mid => Some(o.engine.clone()),
                    Condition::HighAll | Condition::Split => o.high_performance.clone(),
                };
                let mut environment = if condition == Condition::C {
                    Vec::new()
                } else {
                    o.environment.clone()
                };
                if let Some((name, value)) = condition.variable() {
                    environment.push((name.into(), value.into()));
                }
                let plan = Plan {
                    scenario: &scenario,
                    load,
                    iterations: results.calibrations[&load.name],
                    condition,
                    repetition,
                    workload: &o.workload,
                    engine,
                    folder: o
                        .out
                        .join(format!("{}-{condition:?}-{repetition}", load.name)),
                    keep_clips: o.keep_clips,
                    environment: &environment,
                    external: o.external.as_deref(),
                };
                println!("rep {repetition} {} {}", load.name, condition.label());
                let trial = plan.run(&gpu);
                for error in &trial.errors {
                    println!("  ! {error}");
                }
                results.trials.push(trial);
                // Written after every trial: an interrupted run keeps its data.
                save(results, &o.out)?;
                std::thread::sleep(Duration::from_secs(3));
            }
        }
    }
    Ok(())
}

fn run(args: &[String]) -> Result<bool, String> {
    let o = parse_run(args)?;
    let mut scenario = Scenario::load(&o.scenario)?;
    if let Some(n) = o.repetitions {
        scenario.repetitions = n;
    }
    check_ready(&o)?;
    let here = std::env::current_dir().map_err(|e| e.to_string())?;
    scenario.check_timelines(&here)?;
    let started = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut engines = BTreeMap::from([("D".to_string(), o.engine.display().to_string())]);
    if let Some(previous) = &o.previous {
        engines.insert("C".into(), previous.display().to_string());
    }
    if let Some(high) = &o.high_performance {
        engines.insert("HighAll, Split".into(), high.display().to_string());
    }
    let repository = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut results = Results {
        run_id: format!("{started}-{}", scenario.name),
        inventory: inventory::collect(&repository),
        engines,
        calibrations: BTreeMap::new(),
        trials: Vec::new(),
        scenario,
    };
    println!("calibrating");
    for load in &results.scenario.loads {
        let iterations = calibrate(&results.scenario, load, &o.workload)?;
        results.calibrations.insert(load.name.clone(), iterations);
    }
    run_trials(&o, &mut results)?;
    println!("\n{}", o.out.join("report.md").display());
    Ok(results.trials.iter().all(|t| t.errors.is_empty()))
}

fn validate(args: &[String]) -> Result<bool, String> {
    let path = args.first().ok_or("validate needs a clip")?;
    let value = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .and_then(|v| v.parse::<u32>().ok())
            .ok_or_else(|| format!("{name} <n> is required"))
    };
    let report = clip::validate(
        Path::new(path),
        f64::from(value("--seconds")?),
        value("--fps")?,
    )?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    Ok(report.failures.is_empty())
}

fn regenerate(args: &[String]) -> Result<bool, String> {
    let path = args.first().ok_or("report needs results.json")?;
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let results: Results = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    println!("{}", report::markdown(&results));
    Ok(true)
}

/// Exit code 0: everything passed; 1: a trial or clip failed; 2: could not run.
pub fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("inventory") => {
            let here = std::env::current_dir().unwrap_or_default();
            println!("{:#}", inventory::collect(&here));
            Ok(true)
        }
        Some("run") => run(&args[1..]),
        Some("soak") => crate::soak::run(&args[1..]),
        Some("validate") => validate(&args[1..]),
        Some("report") => regenerate(&args[1..]),
        Some("probe") => crate::probe_cli::probe(&args[1..]),
        Some("hazard") => crate::probe_cli::hazard(&args[1..]),
        Some("cursor") => crate::probe_cli::move_cursor(&args[1..]),
        _ => {
            println!("{HELP}");
            Ok(true)
        }
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(message) => {
            eprintln!("otomachi-bench: {message}");
            ExitCode::from(2)
        }
    }
}
