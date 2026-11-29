//! Playing a timeline: which phase the clock is in, its CPU workers, and what
//! each phase actually used.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

use otomachi_gpu_workload::metrics;
use otomachi_gpu_workload::timeline::{Moment, Phase, PhaseReport, Timeline};

/// Worker `index`: busy its duty of every 10 ms while the phase wants it.
fn keep_busy(index: u32, active: &AtomicU32, duty_permille: &AtomicU32, stop: &AtomicBool) {
    let period = Duration::from_millis(10);
    while !stop.load(Ordering::Relaxed) {
        let started = Instant::now();
        if index < active.load(Ordering::Relaxed) {
            let busy = period * duty_permille.load(Ordering::Relaxed) / 1000;
            while started.elapsed() < busy {
                std::hint::spin_loop();
            }
        }
        std::thread::sleep(period.saturating_sub(started.elapsed()));
    }
}

/// Background threads that keep cores busy part of the time.
struct Workers {
    active: Arc<AtomicU32>,
    duty_permille: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
}

impl Workers {
    fn new(most: u32) -> Self {
        // Always leaves two logical processors free: the PC stays reachable.
        let cores = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
        let most = (most as usize).min(cores.saturating_sub(2));
        let workers = Self {
            active: Arc::default(),
            duty_permille: Arc::default(),
            stop: Arc::default(),
        };
        for index in 0..most as u32 {
            let (active, duty, stop) = (
                Arc::clone(&workers.active),
                Arc::clone(&workers.duty_permille),
                Arc::clone(&workers.stop),
            );
            std::thread::spawn(move || keep_busy(index, &active, &duty, &stop));
        }
        workers
    }

    fn set(&self, phase: &Phase) {
        self.active.store(phase.cpu_workers, Ordering::Relaxed);
        self.duty_permille
            .store((phase.cpu_duty * 1000.0) as u32, Ordering::Relaxed);
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// CPU time of this process so far, in seconds.
fn process_cpu_seconds() -> f64 {
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: a constant pseudo handle.
    let process = unsafe { GetCurrentProcess() };
    // SAFETY: that handle and four valid out-pointers.
    let read = unsafe { GetProcessTimes(process, created, exited, kernel, user) };
    if read.is_err() {
        return 0.0;
    }
    let seconds = |t: &FILETIME| {
        ((u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)) as f64 / 1e7
    };
    seconds(&times[2]) + seconds(&times[3])
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Default)]
struct Totals {
    seconds: f64,
    cpu_seconds: f64,
    frame_ms: Vec<f64>,
    gpu_ms: Vec<f64>,
    video_memory_mb: u64,
    spans: Vec<[u64; 2]>,
}

struct Visit {
    phase: usize,
    lap: u64,
    since: Instant,
    cpu: f64,
    unix_ms: u64,
}

pub struct Player {
    timeline: Timeline,
    started: Instant,
    visit: Option<Visit>,
    totals: Vec<Totals>,
    workers: Workers,
    measuring: bool,
}

impl Player {
    pub fn new(timeline: Timeline) -> Self {
        let workers = Workers::new(timeline.most(|p| p.cpu_workers));
        Self {
            totals: timeline.phases.iter().map(|_| Totals::default()).collect(),
            timeline,
            started: Instant::now(),
            visit: None,
            workers,
            measuring: false,
        }
    }

    pub const fn timeline(&self) -> &Timeline {
        &self.timeline
    }

    /// Starts again from the first phase and keeps figures from now on.
    pub fn measure_from_start(&mut self) {
        self.started = Instant::now();
        self.visit = None;
        self.measuring = true;
        self.totals.iter_mut().for_each(|t| *t = Totals::default());
    }

    /// The moment now, and whether a phase has just begun.
    pub fn tick(&mut self, video_memory_mb: u64) -> (Moment, bool) {
        let moment = self.timeline.at(self.started.elapsed().as_secs_f64());
        let same = self
            .visit
            .as_ref()
            .is_some_and(|v| v.phase == moment.phase && v.lap == moment.lap);
        if !same {
            self.leave(video_memory_mb);
            self.workers.set(&self.timeline.phases[moment.phase]);
            self.visit = Some(Visit {
                phase: moment.phase,
                lap: moment.lap,
                since: Instant::now(),
                cpu: process_cpu_seconds(),
                unix_ms: unix_ms(),
            });
        }
        (moment, !same)
    }

    fn leave(&mut self, video_memory_mb: u64) {
        let Some(visit) = self.visit.take() else {
            return;
        };
        if !self.measuring {
            return;
        }
        let totals = &mut self.totals[visit.phase];
        totals.seconds += visit.since.elapsed().as_secs_f64();
        totals.cpu_seconds += (process_cpu_seconds() - visit.cpu).max(0.0);
        totals.video_memory_mb = totals.video_memory_mb.max(video_memory_mb);
        totals.spans.push([visit.unix_ms, unix_ms()]);
    }

    pub fn frame(&mut self, frame_ms: Option<f64>, gpu_ms: impl Iterator<Item = f64>) {
        let Some(phase) = self.visit.as_ref().map(|v| v.phase) else {
            return;
        };
        if self.measuring {
            let totals = &mut self.totals[phase];
            totals.frame_ms.extend(frame_ms);
            totals.gpu_ms.extend(gpu_ms);
        }
    }

    /// What each phase used since the measurement began.
    pub fn report(&mut self, video_memory_mb: u64) -> Vec<PhaseReport> {
        self.leave(video_memory_mb);
        self.timeline
            .phases
            .iter()
            .zip(&self.totals)
            .map(|(phase, t)| PhaseReport {
                name: phase.name.clone(),
                fps_limit: phase.fps,
                frames: t.frame_ms.len(),
                seconds: t.seconds,
                avg_fps: t.frame_ms.len() as f64 / t.seconds.max(1e-9),
                frame_ms: metrics::distribution(&t.frame_ms),
                gpu_ms_median: metrics::distribution(&t.gpu_ms).median,
                cpu_percent_of_core: t.cpu_seconds / t.seconds.max(1e-9) * 100.0,
                video_memory_mb: t.video_memory_mb,
                spans_unix_ms: t.spans.clone(),
            })
            .collect()
    }
}
