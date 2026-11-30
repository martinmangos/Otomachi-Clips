//! How much of the PC everything else uses while a soak records: not the
//! engine, not the load, and for the GPU not Windows' compositor either. Only
//! totals: no program is named or recorded.

use std::process::Child;
use std::time::Instant;

use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Threading::GetSystemTimes;

use crate::counters::{self, GpuCounters, Sample};
use crate::process;

/// CPU seconds of every processor not spent idle, since the PC started.
fn busy_seconds() -> Option<f64> {
    let [mut idle, mut kernel, mut user] = [FILETIME::default(); 3];
    // SAFETY: three valid out-pointers.
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    let seconds = |t: FILETIME| {
        ((u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)) as f64 / 1e7
    };
    // Kernel time includes the idle time.
    Some(seconds(kernel) + seconds(user) - seconds(idle))
}

/// The busiest 3D engine of any adapter, counting only other processes.
pub fn gpu_3d(samples: &[Sample], ours: &[u32]) -> f64 {
    let others: Vec<Sample> = samples
        .iter()
        .filter(|s| s.kind == "3D" && !ours.contains(&s.pid))
        .cloned()
        .collect();
    counters::by_kind(&others, None)
        .into_values()
        .fold(0.0, f64::max)
}

#[derive(Debug, Clone, Copy)]
struct Reading {
    at: Instant,
    busy: f64,
    /// CPU seconds of the engine and the load.
    ours: f64,
}

pub struct Others {
    gpu: GpuCounters,
    previous: Option<Reading>,
}

impl Others {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            gpu: GpuCounters::new()?,
            previous: None,
        })
    }

    fn read(engine: &Child, load: &Child) -> Option<Reading> {
        let cpu = |child| process::usage(child).map(|u| u.cpu_seconds);
        Some(Reading {
            at: Instant::now(),
            busy: busy_seconds()?,
            ours: cpu(engine)? + cpu(load)?,
        })
    }

    /// Since the previous call: the CPU of everything else, in % of one core
    /// (`None` on the first call), and their GPU 3D use.
    pub fn measure(&mut self, engine: &Child, load: &Child) -> (Option<f64>, f64) {
        let reading = Self::read(engine, load);
        let cpu = self.previous.zip(reading).map(|(before, now)| {
            let spent = (now.busy - before.busy) - (now.ours - before.ours);
            let wall = (now.at - before.at).as_secs_f64().max(0.001);
            (spent / wall * 100.0).max(0.0)
        });
        self.previous = reading;
        let compositor = process::pid_of("dwm.exe").unwrap_or(0);
        let ours = [engine.id(), load.id(), compositor];
        (cpu, gpu_3d(&self.gpu.collect(), &ours))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_processes_gpu_is_the_busiest_3d_engine_without_ours() {
        let sample = |pid, engine, kind: &str, percent| Sample {
            pid,
            adapter: "0x1".into(),
            engine,
            kind: kind.into(),
            percent,
        };
        let samples = [
            sample(1, 0, "3D", 60.0),
            sample(2, 0, "3D", 7.0),
            sample(3, 0, "3D", 5.0),
            sample(3, 1, "3D", 9.0),
            sample(3, 2, "VideoDecode", 80.0),
        ];
        assert!((gpu_3d(&samples, &[1]) - 12.0).abs() < 1e-9);
        assert!(gpu_3d(&samples, &[1, 2, 3]).abs() < 1e-9);
    }
}
