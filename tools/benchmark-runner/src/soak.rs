//! A long recording (`soak`): one engine records a paced load for minutes or
//! hours, saves a clip every so often, and its resources are sampled. Clips are
//! validated after the recording, so decoding them does not load the PC being
//! watched. What is already measured is on disk if the run is stopped.

mod others;
mod report;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};

use crate::cli::{self, RunOptions};
use crate::clip::{self, ClipReport};
use crate::engine::{Engine, Launch};
use crate::inventory;
use crate::process::{self, Job};
use crate::scenario::{Load, Scenario};
use crate::stages;
use crate::workload::{self, Workload};

const SAMPLE_EVERY: Duration = Duration::from_secs(5);
const MAX_MINUTES: u64 = 240;
/// The engine normally uses about 250 MB: far beyond this it is leaking, and
/// the run ends before the PC runs short of memory.
const MAX_ENGINE_PRIVATE_MB: f64 = 2048.0;
/// This many engine status requests in a row without an answer end the run.
const MAX_SILENT_CHECKS: u32 = 3;

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Sample {
    pub at_s: f64,
    /// % of one core since the previous sample.
    pub cpu_percent_of_core: f64,
    pub working_set_mb: f64,
    pub private_mb: f64,
    pub handles: u32,
    pub threads: u32,
    /// CPU of everything but the engine and the load, % of one core.
    pub other_cpu_percent_of_core: f64,
    /// GPU 3D use of everything but them and the compositor, %.
    pub other_gpu_3d_percent: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Save {
    pub at_s: f64,
    pub latency_ms: f64,
    pub path: PathBuf,
    /// Filled in after the recording.
    pub clip: Option<ClipReport>,
}

#[derive(Debug, Serialize)]
pub struct Soak {
    pub inventory: serde_json::Value,
    pub scenario: Scenario,
    pub iterations: u32,
    pub planned_seconds: u64,
    pub save_every_seconds: u64,
    pub started_unix_ms: u64,
    pub recorded_seconds: f64,
    /// Why the recording ended; empty while it runs.
    pub ended: String,
    pub encoder: Option<String>,
    pub samples: Vec<Sample>,
    pub saves: Vec<Save>,
    pub intervals: Vec<stages::Interval>,
    pub workload: Option<workload::Report>,
    pub errors: Vec<String>,
}

struct Plan {
    options: RunOptions,
    minutes: u64,
    save_every: u64,
}

/// Takes `--minutes` and `--save-every`; the rest are the options of `run`.
fn parse(args: &[String]) -> Result<Plan, String> {
    let mut minutes = None;
    let mut save_every = 120;
    let mut rest = Vec::new();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let mut number = || {
            words
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .ok_or_else(|| format!("{word} needs a number"))
        };
        match word.as_str() {
            "--minutes" => minutes = Some(number()?),
            "--save-every" => save_every = number()?,
            _ => rest.push(word.clone()),
        }
    }
    let minutes = minutes.ok_or("soak needs --minutes")?;
    if !(1..=MAX_MINUTES).contains(&minutes) {
        return Err(format!("--minutes must be 1 to {MAX_MINUTES}"));
    }
    if save_every < 20 {
        return Err("--save-every must be at least 20 seconds".into());
    }
    Ok(Plan {
        options: cli::parse_run(&rest)?,
        minutes,
        save_every,
    })
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn write(soak: &Soak, out: &Path) -> Result<(), String> {
    let json = serde_json::to_vec(soak).map_err(|e| e.to_string())?;
    std::fs::write(out.join("soak.json"), json).map_err(|e| e.to_string())?;
    std::fs::write(out.join("report.md"), report::markdown(soak)).map_err(|e| e.to_string())
}

/// What watching the recording needs between ticks.
struct Watch<'a> {
    out: &'a Path,
    started: Instant,
    log: std::fs::File,
    previous_cpu: (Instant, f64),
    silent_checks: u32,
    others: others::Others,
}

impl Watch<'_> {
    fn seconds(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// Samples the engine; the reason to end the run, if there is one.
    fn sample(
        &mut self,
        engine: &Engine,
        load: &Workload,
        soak: &mut Soak,
    ) -> Result<Option<String>, String> {
        let Some(usage) = process::usage(engine.child()) else {
            return Ok(Some("the engine process cannot be read".into()));
        };
        let (when, cpu) = self.previous_cpu;
        let now = Instant::now();
        let megabytes = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
        let (other_cpu, other_gpu) = self.others.measure(engine.child(), load.child());
        let sample = Sample {
            at_s: self.seconds(),
            cpu_percent_of_core: (usage.cpu_seconds - cpu) / (now - when).as_secs_f64().max(0.001)
                * 100.0,
            working_set_mb: megabytes(usage.working_set),
            private_mb: megabytes(usage.private_bytes),
            handles: usage.handles,
            threads: usage.threads,
            other_cpu_percent_of_core: other_cpu.unwrap_or(0.0),
            other_gpu_3d_percent: other_gpu,
        };
        self.previous_cpu = (now, usage.cpu_seconds);
        soak.samples.push(sample);
        writeln!(
            self.log,
            "{:.0},{:.1},{:.1},{:.1},{},{},{:.1},{:.1}",
            sample.at_s,
            sample.cpu_percent_of_core,
            sample.working_set_mb,
            sample.private_mb,
            sample.handles,
            sample.threads,
            sample.other_cpu_percent_of_core,
            sample.other_gpu_3d_percent
        )
        .map_err(|e| e.to_string())?;
        if sample.private_mb > MAX_ENGINE_PRIVATE_MB {
            return Ok(Some(format!(
                "the engine reached {:.0} MB of private memory",
                sample.private_mb
            )));
        }
        let low_disk = cli::free_space(self.out).is_some_and(|free| free < cli::MIN_FREE_BYTES);
        Ok(low_disk.then(|| "little free space where results go".into()))
    }

    /// Checks the engine still records and saves a clip.
    fn save(&mut self, engine: &mut Engine, soak: &mut Soak) -> Option<String> {
        let number = soak.saves.len() + 1;
        match engine.status() {
            Ok(status) => {
                self.silent_checks = 0;
                if let Some(error) = status.last_error {
                    return Some(format!("engine error: {error}"));
                }
                if !status.is_recording {
                    return Some(format!("the engine stopped recording: {}", status.state));
                }
            }
            Err(error) => {
                self.silent_checks += 1;
                soak.errors
                    .push(format!("status before save {number}: {error}"));
                if self.silent_checks >= MAX_SILENT_CHECKS {
                    return Some("the engine stopped answering".into());
                }
            }
        }
        let at_s = self.seconds();
        match engine.save(&format!("soak-{number:03}"), soak.scenario.replay_seconds) {
            Ok((path, latency_ms)) => soak.saves.push(Save {
                at_s,
                latency_ms,
                path,
                clip: None,
            }),
            Err(error) => soak.errors.push(format!("save {number}: {error}")),
        }
        println!("{:>6.0} s: {} clips saved", at_s, soak.saves.len());
        None
    }
}

/// Records until the planned time or a reason to stop.
fn record(engine: &mut Engine, load: &Workload, soak: &mut Soak, out: &Path) -> Result<(), String> {
    let mut log = std::fs::File::create(out.join("samples.csv")).map_err(|e| e.to_string())?;
    writeln!(
        log,
        "at_s,cpu_percent_of_core,working_set_mb,private_mb,handles,threads,other_cpu_percent_of_core,other_gpu_3d_percent"
    )
    .map_err(|e| e.to_string())?;
    let started = Instant::now();
    let cpu = process::usage(engine.child()).map_or(0.0, |u| u.cpu_seconds);
    let mut watch = Watch {
        out,
        started,
        log,
        previous_cpu: (started, cpu),
        silent_checks: 0,
        others: others::Others::new()?,
    };
    // The first reading only sets where the next one starts.
    watch.others.measure(engine.child(), load.child());
    let planned = Duration::from_secs(soak.planned_seconds);
    let every = Duration::from_secs(soak.save_every_seconds);
    let (mut tick, mut next_save) = (started, every);
    while started.elapsed() < planned {
        tick += SAMPLE_EVERY;
        std::thread::sleep(tick.saturating_duration_since(Instant::now()));
        if let Some(reason) = watch.sample(engine, load, soak)? {
            soak.ended = reason;
            break;
        }
        if started.elapsed() >= next_save {
            next_save += every;
            if let Some(reason) = watch.save(engine, soak) {
                soak.ended = reason;
                break;
            }
            write(soak, out)?;
        }
    }
    soak.recorded_seconds = watch.seconds();
    if soak.ended.is_empty() {
        soak.ended = "completed".into();
    }
    Ok(())
}

/// Validates every saved clip; those that pass are removed.
fn validate_clips(soak: &mut Soak, out: &Path, load: &Load, keep: bool) {
    let seconds = f64::from(soak.scenario.replay_seconds);
    let fps = soak.scenario.engine.fps;
    let own = std::path::absolute(out).ok();
    for save in &mut soak.saves {
        let mut report = match clip::validate(&save.path, seconds, fps) {
            Ok(report) => report,
            Err(error) => {
                soak.errors
                    .push(format!("validate {}: {error}", save.path.display()));
                continue;
            }
        };
        if load.fps == 0 || load.fps >= fps {
            clip::require_new_pictures(&mut report);
        }
        for failure in &report.failures {
            soak.errors
                .push(format!("clip at {:.0} s: {failure}", save.at_s));
        }
        // Only clips inside this run's folder; one that failed is evidence.
        let inside =
            own.as_ref().is_some_and(|f| save.path.starts_with(f)) || save.path.starts_with(out);
        if !keep && inside && report.failures.is_empty() {
            let _ = std::fs::remove_file(&save.path);
            let _ = std::fs::remove_file(save.path.with_extension("jpg"));
            let _ = std::fs::remove_file(save.path.with_extension("clip"));
        }
        save.clip = Some(report);
    }
}

fn execute(plan: &Plan, soak: &mut Soak) -> Result<(), String> {
    let o = &plan.options;
    let load = soak.scenario.loads[0].clone();
    let job = Job::new().map_err(|e| e.to_string())?;
    let title = format!("OtomachiBench-{}", std::process::id());
    let mut load_process = Workload::start(
        &o.workload,
        &workload::Options {
            load: &load,
            title: &title,
            seed: soak.scenario.seed,
            iterations: Some(soak.iterations),
            calibrate_seconds: 0,
            max_seconds: soak.planned_seconds + soak.scenario.warmup_seconds + 300,
            // About 4 MB for half an hour at 60 fps.
            frame_log: Some(&o.out.join("frames.csv")),
            timeline: None,
        },
        &job,
    )?;
    load_process.ready()?;
    let folder = o.out.clone();
    let mut engine = Engine::start(
        &Launch {
            executable: &o.engine,
            folder: &folder,
            window_title: &title,
            settings: &soak.scenario.engine,
            replay_seconds: soak.scenario.replay_seconds,
            record: true,
            environment: &o.environment,
        },
        &job,
    )?;
    soak.encoder = engine.wait_ready(true)?.encoder;
    engine.wait_probe()?;
    std::thread::sleep(Duration::from_secs(soak.scenario.warmup_seconds));
    soak.started_unix_ms = unix_ms();
    load_process.send("begin")?;
    record(&mut engine, &load_process, soak, &o.out)?;
    let ended_unix_ms = unix_ms();
    load_process.send("freeze")?;
    match engine.status() {
        Ok(status) => {
            if let Some(error) = status.last_error {
                soak.errors.push(format!("engine: {error}"));
            }
        }
        Err(error) => soak.errors.push(format!("final status: {error}")),
    }
    // One more metrics interval before the engine stops.
    std::thread::sleep(Duration::from_millis(1200));
    soak.intervals = stages::intervals(&engine.metrics, soak.started_unix_ms, ended_unix_ms);
    engine.shutdown();
    match load_process.finish() {
        Ok(report) => soak.workload = Some(report),
        Err(error) => soak.errors.push(error),
    }
    println!("validating {} clips", soak.saves.len());
    validate_clips(soak, &o.out, &load, o.keep_clips);
    Ok(())
}

/// Runs a soak; `true` when it completed without errors.
pub fn run(args: &[String]) -> Result<bool, String> {
    let plan = parse(args)?;
    let o = &plan.options;
    let scenario = Scenario::load(&o.scenario)?;
    if scenario.loads.len() != 1 || scenario.loads[0].timeline.is_some() {
        return Err("soak needs a scenario with exactly one load, without a timeline".into());
    }
    cli::check_ready(o)?;
    let here = std::env::current_dir().map_err(|e| e.to_string())?;
    println!("calibrating");
    let iterations = cli::calibrate(&scenario, &scenario.loads[0], &o.workload)?;
    let mut soak = Soak {
        inventory: inventory::collect(&here),
        scenario,
        iterations,
        planned_seconds: plan.minutes * 60,
        save_every_seconds: plan.save_every,
        started_unix_ms: 0,
        recorded_seconds: 0.0,
        ended: String::new(),
        encoder: None,
        samples: Vec::new(),
        saves: Vec::new(),
        intervals: Vec::new(),
        workload: None,
        errors: Vec::new(),
    };
    // The PC and its screen stay on while recording; Windows forgets this
    // when the process ends.
    // SAFETY: no pointers; only flags for the calling thread.
    unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED) };
    if let Err(error) = execute(&plan, &mut soak) {
        soak.errors.push(error);
    }
    write(&soak, &o.out)?;
    println!("\n{}", o.out.join("report.md").display());
    Ok(soak.ended == "completed" && soak.errors.is_empty())
}
