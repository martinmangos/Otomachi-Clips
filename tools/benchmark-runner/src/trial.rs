//! One trial: the workload, the engine of a condition, the measured window,
//! saved clips and their validation.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use otomachi_gpu_workload::frame_log::now_ticks;

use crate::clip::{self, ClipReport};
use crate::counters::{self, GpuCounters};
use crate::engine::{Engine, Launch};
use crate::external::Recorder;
use crate::phases::{self, PhaseResult, TimedSample};
use crate::process::{self, Job};
use crate::scenario::{Condition, Load, Scenario};
use crate::stages::{self, Pipeline};
use crate::workload::{self, Workload};

/// Settle time after the engine is ready, before the measured window.
const SETTLE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProcessStats {
    /// % of one core over the window.
    pub cpu_percent_of_core: f64,
    pub working_set_mb_max: f64,
    pub private_mb_max: f64,
    pub handles_max: u32,
    pub threads_max: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GpuStats {
    /// Mean utilisation per `adapter/engine`, all processes.
    pub total: BTreeMap<String, f64>,
    pub engine: BTreeMap<String, f64>,
    pub workload: BTreeMap<String, f64>,
    /// Windows' compositor, `dwm.exe`.
    #[serde(default)]
    pub compositor: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveStats {
    pub latency_ms: f64,
    pub clip: ClipReport,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Trace {
    pub window_ticks: Option<(i64, i64)>,
    pub workload_pid: Option<u32>,
    /// The engine, or the other recorder.
    pub recorder_pid: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Trial {
    pub load: String,
    pub condition: Condition,
    pub repetition: u32,
    pub workload: Option<workload::Report>,
    pub engine: Option<ProcessStats>,
    pub gpu: GpuStats,
    pub pipeline: Option<Pipeline>,
    pub encoder: Option<String>,
    /// The measured window on the QPC clock (100 ns ticks) and the processes
    /// in it, to match system traces such as PresentMon's (ADR-043).
    #[serde(default)]
    pub trace: Trace,
    /// A clip saved in the middle of the window and one after it.
    pub saves: Vec<SaveStats>,
    /// With a timeline load, what happened in each phase.
    #[serde(default)]
    pub phases: Vec<PhaseResult>,
    pub errors: Vec<String>,
}

pub struct Plan<'a> {
    pub scenario: &'a Scenario,
    pub load: &'a Load,
    pub iterations: u32,
    pub condition: Condition,
    pub repetition: u32,
    pub workload: &'a Path,
    pub engine: Option<PathBuf>,
    pub folder: PathBuf,
    pub keep_clips: bool,
    pub environment: &'a [(String, String)],
    /// The command of condition E.
    pub external: Option<&'a [String]>,
}

fn unix_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

/// What the measured window collects: samples once a second, and the clip
/// saved in it.
#[derive(Default)]
struct Sampling {
    usage: Vec<process::Usage>,
    gpu: Vec<TimedSample>,
    /// Validated after the window: decoding it would load the PC being measured.
    saved: Option<Saved>,
}

/// A clip on disk and how long saving it took.
struct Saved {
    path: PathBuf,
    latency_ms: f64,
}

fn mean_by_key(samples: &[TimedSample], pid: Option<u32>) -> BTreeMap<String, f64> {
    let mut sums: BTreeMap<String, f64> = BTreeMap::new();
    for sample in samples {
        for (key, value) in counters::by_kind(&sample.counters, pid) {
            *sums.entry(key).or_default() += value;
        }
    }
    sums.into_iter()
        .map(|(k, v)| (k, v / samples.len().max(1) as f64))
        .filter(|(_, v)| *v >= 0.05)
        .collect()
}

fn process_stats(usage: &[process::Usage], seconds: f64) -> Option<ProcessStats> {
    let (first, last) = (usage.first()?, usage.last()?);
    let megabytes = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
    let max = |f: fn(&process::Usage) -> u64| usage.iter().map(f).max().unwrap_or(0);
    Some(ProcessStats {
        cpu_percent_of_core: (last.cpu_seconds - first.cpu_seconds) / seconds * 100.0,
        working_set_mb_max: megabytes(max(|u| u.working_set)),
        private_mb_max: megabytes(max(|u| u.private_bytes)),
        handles_max: usage.iter().map(|u| u.handles).max().unwrap_or(0),
        threads_max: usage.iter().map(|u| u.threads).max().unwrap_or(0),
    })
}

fn external_save(recorder: &Recorder) -> Result<Saved, String> {
    let (path, latency_ms) = recorder.save()?;
    Ok(Saved { path, latency_ms })
}

impl Plan<'_> {
    fn start_workload(&self, job: &Job, title: &str) -> Result<Workload, String> {
        let s = self.scenario;
        std::fs::create_dir_all(&self.folder).map_err(|e| e.to_string())?;
        let frame_log = self.folder.join("frames.csv");
        let options = workload::Options {
            load: self.load,
            title,
            seed: s.seed,
            iterations: Some(self.iterations),
            calibrate_seconds: 0,
            max_seconds: s.warmup_seconds + s.measure_seconds + 120,
            frame_log: Some(&frame_log),
            timeline: self.load.timeline.as_deref(),
        };
        let workload = Workload::start(self.workload, &options, job)?;
        workload.ready()?;
        Ok(workload)
    }

    fn start_engine(&self, job: &Job, title: &str) -> Result<Option<Engine>, String> {
        let Some(executable) = self.engine.as_deref() else {
            return Ok(None);
        };
        let launch = Launch {
            executable,
            folder: &self.folder,
            window_title: title,
            settings: &self.scenario.engine,
            replay_seconds: self.scenario.replay_seconds,
            record: self.condition.records(),
            environment: self.environment,
        };
        Engine::start(&launch, job).map(Some)
    }

    fn save(&self, engine: &mut Engine, name: &str) -> Result<Saved, String> {
        let (path, latency_ms) = engine.save(name, self.scenario.replay_seconds)?;
        Ok(Saved { path, latency_ms })
    }

    fn validate(&self, saved: &Saved) -> Result<SaveStats, String> {
        let mut clip = clip::validate(
            &saved.path,
            f64::from(self.scenario.replay_seconds),
            self.scenario.engine.fps,
        )?;
        // A timeline may slow the load down; otherwise its pace is known.
        let keeps_up = self.load.fps == 0 || self.load.fps >= self.scenario.engine.fps;
        if self.load.timeline.is_none() && keeps_up {
            clip::require_new_pictures(&mut clip);
        }
        // Only the clip this trial just made, inside its own folder.
        let own = std::path::absolute(&self.folder).is_ok_and(|f| saved.path.starts_with(f))
            || saved.path.starts_with(&self.folder);
        // A clip that failed is the evidence of why: it stays.
        if !self.keep_clips && own && clip.failures.is_empty() {
            let _ = std::fs::remove_file(&saved.path);
            let _ = std::fs::remove_file(saved.path.with_extension("jpg"));
            let _ = std::fs::remove_file(saved.path.with_extension("clip"));
        }
        Ok(SaveStats {
            latency_ms: saved.latency_ms,
            clip,
        })
    }

    /// Runs the measured window, saving a clip halfway through when recording.
    fn measure(
        &self,
        workload: &mut Workload,
        engine: &mut Option<Engine>,
        recorder: Option<&Recorder>,
        gpu: &GpuCounters,
        trial: &mut Trial,
    ) -> Result<Sampling, String> {
        let mut sampling = Sampling::default();
        let _ = gpu.collect();
        workload.send("begin")?;
        let window = Duration::from_secs(self.scenario.measure_seconds);
        let started = Instant::now();
        // Half way, but never before the replay is full.
        let save_at = Duration::from_secs(
            (self.scenario.measure_seconds / 2).max(u64::from(self.scenario.replay_seconds)),
        )
        .min(window.saturating_sub(Duration::from_secs(2)));
        let mut tried = false;
        let mut tick = started;
        while started.elapsed() < window {
            tick += Duration::from_secs(1);
            std::thread::sleep(tick.saturating_duration_since(Instant::now()));
            sampling.gpu.push(TimedSample {
                unix_ms: unix_ms() as u64,
                counters: gpu.collect(),
            });
            if let Some(engine) = engine.as_ref() {
                sampling.usage.extend(process::usage(engine.child()));
            }
            if let Some(recorder) = recorder {
                sampling.usage.extend(process::usage_of(recorder.pid));
            }
            if !tried && started.elapsed() >= save_at && self.condition.saves() {
                tried = true;
                let saved = match (engine.as_mut(), recorder) {
                    (Some(engine), _) => Some(self.save(engine, "during")),
                    (None, Some(recorder)) => Some(external_save(recorder)),
                    (None, None) => None,
                };
                match saved {
                    Some(Ok(saved)) => sampling.saved = Some(saved),
                    Some(Err(e)) => trial.errors.push(format!("save during: {e}")),
                    None => {}
                }
            }
        }
        Ok(sampling)
    }

    fn execute(&self, gpu: &GpuCounters, trial: &mut Trial) -> Result<(), String> {
        let job = Job::new().map_err(|e| e.to_string())?;
        let title = format!("OtomachiBench-{}", std::process::id());
        let mut workload = self.start_workload(&job, &title)?;
        let mut engine = self.start_engine(&job, &title)?;
        if let Some(engine) = engine.as_mut() {
            let status = engine.wait_ready(self.condition.encodes())?;
            trial.encoder = status.encoder;
            engine.wait_probe()?;
        }
        let recorder = match (self.condition, self.external) {
            (Condition::E, Some(command)) => Some(Recorder::start(
                command,
                &self.folder,
                &title,
                self.scenario,
            )?),
            _ => None,
        };
        std::thread::sleep(Duration::from_secs(self.scenario.warmup_seconds).max(SETTLE));
        let (from, from_ticks) = (unix_ms(), now_ticks());
        let mut sampling =
            self.measure(&mut workload, &mut engine, recorder.as_ref(), gpu, trial)?;
        let (to, to_ticks) = (unix_ms(), now_ticks());
        let workload_pid = workload.child().id();
        // The figures stop here; the load keeps drawing while the clip after
        // the window is saved, so it ends with the load on screen.
        workload.send("freeze")?;
        let mut clips: Vec<Saved> = sampling.saved.take().into_iter().collect();
        // The process whose GPU and CPU use is the recorder's.
        let engine_pid = engine
            .as_ref()
            .map(|e| e.child().id())
            .or_else(|| recorder.as_ref().map(|r| r.pid));
        if let Some(recorder) = recorder {
            match external_save(&recorder) {
                Ok(saved) => clips.push(saved),
                Err(e) => trial.errors.push(format!("save after: {e}")),
            }
        }
        trial.trace = Trace {
            window_ticks: Some((from_ticks, to_ticks)),
            workload_pid: Some(workload_pid),
            recorder_pid: engine_pid,
        };
        trial.gpu = GpuStats {
            total: mean_by_key(&sampling.gpu, None),
            engine: engine_pid.map_or_else(BTreeMap::new, |p| mean_by_key(&sampling.gpu, Some(p))),
            workload: mean_by_key(&sampling.gpu, Some(workload_pid)),
            compositor: process::pid_of("dwm.exe")
                .map_or_else(BTreeMap::new, |p| mean_by_key(&sampling.gpu, Some(p))),
        };
        trial.engine = process_stats(&sampling.usage, (sampling.usage.len().max(2) - 1) as f64);
        if let Some(mut engine) = engine {
            if self.condition.records() {
                if let Some(error) = engine.status()?.last_error {
                    trial.errors.push(format!("engine: {error}"));
                }
            }
            if self.condition.saves() {
                match self.save(&mut engine, "after") {
                    Ok(saved) => clips.push(saved),
                    Err(e) => trial.errors.push(format!("save after: {e}")),
                }
            }
            // One more metrics interval before the engine stops.
            std::thread::sleep(Duration::from_millis(1200));
            trial.pipeline = stages::window(&engine.metrics, from, to + 1000);
            let _ = std::fs::copy(&engine.log, self.folder.join("engine.log"));
            engine.shutdown();
        }
        trial.workload = Some(workload.finish()?);
        for saved in &clips {
            match self.validate(saved) {
                Ok(stats) => trial.saves.push(stats),
                Err(e) => trial.errors.push(format!("validate clip: {e}")),
            }
        }
        if let Some(report) = &trial.workload {
            let clips: Vec<&ClipReport> = trial.saves.iter().map(|s| &s.clip).collect();
            trial.phases = phases::results(&phases::Inputs {
                reports: &report.phases,
                samples: &sampling.gpu,
                engine_pid,
                clips: &clips,
                frame_log: &self.folder.join("frames.csv"),
                clip_fps: self.scenario.engine.fps,
            });
        }
        Ok(())
    }

    /// Runs the trial; failures are part of the result.
    pub fn run(&self, gpu: &GpuCounters) -> Trial {
        let mut trial = Trial {
            load: self.load.name.clone(),
            condition: self.condition,
            repetition: self.repetition,
            workload: None,
            engine: None,
            trace: Trace::default(),
            gpu: GpuStats::default(),
            pipeline: None,
            encoder: None,
            saves: Vec::new(),
            phases: Vec::new(),
            errors: Vec::new(),
        };
        if let Err(error) = self.execute(gpu, &mut trial) {
            trial.errors.push(error);
        }
        for save in &trial.saves {
            for failure in &save.clip.failures {
                trial.errors.push(format!("clip: {failure}"));
            }
        }
        trial
    }
}
