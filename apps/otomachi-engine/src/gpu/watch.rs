//! Looks at what is recorded every two seconds and says when this engine should
//! hand over to the other build. Windows' own counters are all it reads.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use otomachi_capture_win::enumerate_windows;
use otomachi_capture_win::gpu_load::{GpuCounters, Sample, process_names};
use otomachi_common::{CaptureSource, GpuPreference};
use tokio::sync::Mutex;
use tracing::{info, warn};

use super::decide::{Health, Observation, Switcher, forced, wanted};
use super::observe::{Adapters, Recorded, Use, observe};
use super::{EXIT_HIGH_PERFORMANCE_FAILED, Role};
use crate::pipeline::{DynamicSource, followed_target, parse_dynamic_source};
use crate::service::{EngineService, GpuView};

const LOOK_EVERY: Duration = Duration::from_secs(2);

/// What this engine was started as.
#[derive(Debug, Clone)]
pub struct Setup {
    pub role: Role,
    /// The high-performance GPU already failed: do not go back to it.
    pub blocked: bool,
    pub adapters: Adapters,
}

fn uses(samples: Vec<Sample>) -> Vec<Use> {
    samples
        .into_iter()
        .map(|s| Use {
            pid: s.pid,
            adapter: s.adapter,
            drawing: s.kind == "3D",
            percent: s.percent,
        })
        .collect()
}

/// `Game`, `game.exe` and `GAME.EXE` name the same program.
fn program_name(text: &str) -> String {
    text.trim()
        .to_ascii_lowercase()
        .trim_end_matches(".exe")
        .to_string()
}

/// Every process with the executable `name`: some programs draw from a child
/// process of the same executable.
fn processes_called(name: &str, names: &HashMap<u32, String>) -> Vec<u32> {
    let name = program_name(name);
    names
        .iter()
        .filter(|(_, other)| program_name(other) == name)
        .map(|(pid, _)| *pid)
        .collect()
}

fn program_of(pid: u32, names: &HashMap<u32, String>) -> Recorded {
    Recorded::Program(
        names
            .get(&pid)
            .map(|name| processes_called(name, names))
            .unwrap_or_default(),
    )
}

/// What the source `spec` means for the GPU choice right now.
fn recorded(spec: &str, names: &HashMap<u32, String>) -> Recorded {
    match parse_dynamic_source(spec) {
        Some(DynamicSource::Process(exe)) => Recorded::Program(processes_called(&exe, names)),
        Some(DynamicSource::Auto | DynamicSource::Primary) => match followed_target() {
            Some(CaptureSource::Application { pid }) => program_of(pid, names),
            _ => Recorded::Screen,
        },
        None => match spec.strip_prefix("window:") {
            Some(title) => {
                let lower = title.to_lowercase();
                enumerate_windows()
                    .unwrap_or_default()
                    .into_iter()
                    .find(|w| w.title == title || w.title.to_lowercase().contains(&lower))
                    .map_or_else(
                        || Recorded::Program(Vec::new()),
                        |w| program_of(w.pid, names),
                    )
            }
            None => Recorded::Screen,
        },
    }
}

/// The watcher's memory between two looks.
struct Watcher {
    setup: Setup,
    counters: Option<GpuCounters>,
    switcher: Switcher,
    health: Health,
    source: Option<String>,
}

impl Watcher {
    fn new(setup: Setup) -> Self {
        let counters = GpuCounters::new()
            .map_err(
                |error| warn!(%error, "cannot read GPU use: the GPU will not change by itself"),
            )
            .ok();
        Self {
            setup,
            counters,
            switcher: Switcher::default(),
            health: Health::default(),
            source: None,
        }
    }

    /// One look; the exit code when it is time to hand over.
    fn look(&mut self, view: &GpuView, now: Instant) -> Option<u8> {
        if self.source.as_ref() != Some(&view.source) {
            if self.source.is_some() {
                self.switcher.source_changed(now);
            }
            self.source = Some(view.source.clone());
        }
        let current = self.setup.role;
        if let Some(role) =
            forced(view.preference, self.setup.blocked).filter(|role| *role != current)
        {
            info!(
                to = role.as_arg(),
                choice = view.preference.as_str(),
                "changing the recording GPU, as chosen"
            );
            return Some(role.exit_code());
        }
        // Read on every look: a reading covers the time since the one before.
        let seen = self.counters.as_ref().map(|counters| {
            let uses = uses(counters.collect());
            let names = process_names();
            let target = recorded(&view.source, &names);
            observe(&uses, &names, &target, &self.setup.adapters)
        });
        if current == Role::HighPerformance {
            let expects = view.recording && !view.away && seen != Some(Observation::Program(None));
            if self.health.failed(now, expects, view.has_video) {
                warn!("no video from the high-performance GPU: going back to the other one");
                return Some(EXIT_HIGH_PERFORMANCE_FAILED);
            }
        }
        let stays = view.preference != GpuPreference::Auto
            || !view.recording
            || (self.setup.blocked && current == Role::PowerSaving);
        if stays {
            self.switcher.reset();
            return None;
        }
        let want = seen.as_ref().and_then(|seen| wanted(seen, current));
        let role = self.switcher.step(now, current, want, view.replay)?;
        info!(
            to = role.as_arg(),
            evidence = ?seen,
            source = %view.source.split(':').next().unwrap_or_default(),
            "changing the recording GPU"
        );
        Some(role.exit_code())
    }
}

/// Runs until this engine should hand over; the code to end with.
pub async fn watch(service: Arc<Mutex<EngineService>>, setup: Setup) -> u8 {
    let mut watcher = Watcher::new(setup);
    loop {
        tokio::time::sleep(LOOK_EVERY).await;
        let view = service.lock().await.gpu_view();
        if let Some(code) = watcher.look(&view, Instant::now()) {
            return code;
        }
    }
}
