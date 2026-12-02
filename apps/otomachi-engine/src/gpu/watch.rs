//! Looks at what is recorded every two seconds and moves the recording to the
//! GPU it calls for (ADR-053, ADR-054). Windows' own counters are all it reads.
//!
//! A change inside this process needs nothing but a new device: the engine runs
//! on one GPU by default and can record on the other. Only reaching the
//! high-performance GPU from a process that started on the other one needs
//! another build of the engine, which a supervisor starts.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use otomachi_capture_win::displays::adapter_driving;
use otomachi_capture_win::enumerate_windows;
use otomachi_capture_win::gpu_load::{GpuCounters, Sample, process_names};
use otomachi_common::{AdapterId, CaptureSource, GpuPreference};
use otomachi_ipc::CaptureGpu;
use tokio::sync::Mutex;
use tracing::{debug, info, warn};

use super::decide::{Health, Observation, Switcher, forced, wanted};
use super::observe::{Adapters, Recorded, Use, observe};
use super::placement::{Move, Placement};
use super::{EXIT_HIGH_PERFORMANCE_FAILED, Role};
use crate::pipeline::{DynamicSource, followed_target, parse_dynamic_source};
use crate::service::{EngineService, GpuView};

const LOOK_EVERY: Duration = Duration::from_secs(2);

/// The two GPUs as this PC names them.
#[derive(Debug, Clone)]
pub struct Cards {
    pub power_saving: AdapterId,
    pub high_performance: AdapterId,
    pub power_saving_name: String,
    pub high_performance_name: String,
}

impl Cards {
    fn id(&self, role: Role) -> AdapterId {
        match role {
            Role::PowerSaving => self.power_saving,
            Role::HighPerformance => self.high_performance,
        }
    }

    fn name(&self, role: Role) -> &str {
        match role {
            Role::PowerSaving => &self.power_saving_name,
            Role::HighPerformance => &self.high_performance_name,
        }
    }

    fn role_of(&self, id: AdapterId) -> Option<Role> {
        [Role::PowerSaving, Role::HighPerformance]
            .into_iter()
            .find(|role| self.id(*role) == id)
    }
}

/// What this engine is and can do.
#[derive(Debug, Clone)]
pub struct Setup {
    /// The GPU this process runs on by default.
    pub native: Role,
    /// The GPU recording from the start.
    pub start: Role,
    /// A supervisor can start the other build of the engine.
    pub supervised: bool,
    /// The high-performance GPU already failed: do not go back to it.
    pub blocked: bool,
    /// Moves by itself; if not, only what the user chose.
    pub automatic: bool,
    pub counters: Adapters,
    pub cards: Cards,
}

impl Setup {
    /// The name of the GPU the recording starts on.
    #[must_use]
    pub fn cards_name(&self) -> &str {
        self.cards.name(self.start)
    }

    /// What reaching `role` takes from this engine.
    #[must_use]
    pub fn reach(&self, role: Role, explicit_failed: bool) -> Reach {
        if role == self.native {
            Reach::InProcess
        } else if self.native == Role::HighPerformance && !explicit_failed {
            // The other GPU, from a process that runs on the faster one.
            Reach::InProcess
        } else if self.supervised && !(role == Role::HighPerformance && self.blocked) {
            Reach::Handover
        } else {
            Reach::No
        }
    }

    /// The adapter to record on to be on `role` (`None`: this process's own).
    #[must_use]
    pub fn adapter_for(&self, role: Role) -> Option<AdapterId> {
        (role != self.native).then(|| self.cards.id(role))
    }
}

/// What it takes to record on a GPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    InProcess,
    Handover,
    No,
}

/// What a look asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Stay,
    /// Record on this GPU from this process.
    Move(Role),
    /// End with this code, for the other build to start.
    Handover(u8),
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

/// The GPU Windows says drives the screen `spec` names.
fn driven_by(spec: &str, cards: &Cards) -> Option<Role> {
    let monitors = otomachi_capture_win::enumerate_monitors().ok()?;
    let monitor = match spec
        .strip_prefix("monitor:")
        .and_then(|n| n.parse::<u32>().ok())
    {
        Some(id) => monitors.iter().find(|m| m.id == id),
        None => monitors.iter().find(|m| m.primary),
    }?;
    cards.role_of(adapter_driving(&monitor.name)?)
}

/// What the source `spec` means for the GPU choice right now.
fn recorded(spec: &str, names: &HashMap<u32, String>, cards: &Cards) -> Recorded {
    let screen = || Recorded::Screen {
        driven_by: driven_by(spec, cards),
    };
    match parse_dynamic_source(spec) {
        Some(DynamicSource::Process(exe)) => Recorded::Program(processes_called(&exe, names)),
        Some(DynamicSource::Auto | DynamicSource::Primary) => match followed_target() {
            Some(CaptureSource::Application { pid }) => program_of(pid, names),
            _ => screen(),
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
            None => screen(),
        },
    }
}

/// The watcher's memory between two looks.
struct Watcher {
    setup: Setup,
    current: Role,
    counters: Option<GpuCounters>,
    switcher: Switcher,
    health: Health,
    placement: Placement,
    source: Option<String>,
    /// The recording on the other GPU did not produce video.
    explicit_failed: bool,
}

impl Watcher {
    fn new(setup: Setup) -> Self {
        let counters = GpuCounters::new()
            .map_err(
                |error| warn!(%error, "cannot read GPU use: the GPU will not change by itself"),
            )
            .ok();
        Self {
            current: setup.start,
            setup,
            counters,
            switcher: Switcher::default(),
            health: Health::default(),
            placement: Placement::default(),
            source: None,
            explicit_failed: false,
        }
    }

    /// The way to be on `role`, as far as this engine can.
    fn route(&self, role: Role) -> Action {
        if role == self.current {
            return Action::Stay;
        }
        match self.setup.reach(role, self.explicit_failed) {
            Reach::InProcess => Action::Move(role),
            Reach::Handover => Action::Handover(role.exit_code()),
            Reach::No => Action::Stay,
        }
    }

    /// The other GPU, when this process can record on it by itself.
    fn other(&self) -> Option<Role> {
        let other = match self.current {
            Role::PowerSaving => Role::HighPerformance,
            Role::HighPerformance => Role::PowerSaving,
        };
        (self.setup.reach(other, self.explicit_failed) == Reach::InProcess).then_some(other)
    }

    fn note_source(&mut self, view: &GpuView, now: Instant) {
        if self.source.as_ref() != Some(&view.source) {
            if self.source.is_some() {
                self.switcher.source_changed(now);
                self.placement.new_source();
            }
            self.source = Some(view.source.clone());
        }
    }

    /// One look.
    fn look(&mut self, view: &GpuView, now: Instant) -> Action {
        self.note_source(view, now);
        if let Some(role) = forced(view.preference, self.setup.blocked) {
            let action = self.route(role);
            if action != Action::Stay {
                info!(
                    to = role.as_arg(),
                    choice = view.preference.as_str(),
                    "changing the recording GPU, as chosen"
                );
                return action;
            }
        }
        // Read on every look: a reading covers the time since the one before.
        let seen = self.counters.as_ref().map(|counters| {
            let uses = uses(counters.collect());
            let names = process_names();
            let target = recorded(&view.source, &names, &self.setup.cards);
            observe(&uses, &names, &target, &self.setup.counters)
        });
        if let Some(action) = self.check_video(view, now, seen.as_ref()) {
            return action;
        }
        let stays =
            view.preference != GpuPreference::Auto || !self.setup.automatic || !view.recording;
        if stays {
            self.switcher.reset();
            self.placement.reset();
            return Action::Stay;
        }
        self.decide(view, now, seen.as_ref())
    }

    /// A recording on another GPU that shows nothing is given up.
    fn check_video(
        &mut self,
        view: &GpuView,
        now: Instant,
        seen: Option<&Observation>,
    ) -> Option<Action> {
        let on_other = self.current != self.setup.native;
        if self.current != Role::HighPerformance && !on_other {
            return None;
        }
        let expects = view.recording && !view.away && seen != Some(&Observation::Program(None));
        if !self.health.failed(now, expects, view.has_video) {
            return None;
        }
        if on_other {
            warn!(
                gpu = self.setup.cards.name(self.current),
                "no video from the other GPU: going back to this process's own"
            );
            self.explicit_failed = true;
            return Some(Action::Move(self.setup.native));
        }
        warn!("no video from the high-performance GPU: going back to the other one");
        Some(Action::Handover(EXIT_HIGH_PERFORMANCE_FAILED))
    }

    fn decide(&mut self, view: &GpuView, now: Instant, seen: Option<&Observation>) -> Action {
        // A recording that goes badly tries the other GPU, and keeps what measures better.
        match self
            .placement
            .step(now, self.current, view.stats, view.recording, self.other())
        {
            Some(Move::Try(role)) => {
                info!(
                    to = role.as_arg(),
                    "the recording goes badly: trying the other GPU"
                );
                return self.route(role);
            }
            Some(Move::Revert(role)) => {
                info!(
                    to = role.as_arg(),
                    "the other GPU did not do better: going back"
                );
                return self.route(role);
            }
            None => {}
        }
        if self.placement.trying() || self.placement.pinned(now) {
            self.switcher.reset();
            return Action::Stay;
        }
        let want = seen
            .and_then(|seen| wanted(seen, self.current))
            .filter(|role| *role == self.current || !self.placement.rejects(now, *role));
        debug!(?seen, ?want, current = self.current.as_arg(), "GPU look");
        let Some(role) = self.switcher.step(now, self.current, want, view.replay) else {
            return Action::Stay;
        };
        info!(
            to = role.as_arg(),
            evidence = ?seen,
            source = %view.source.split(':').next().unwrap_or_default(),
            "changing the recording GPU"
        );
        self.route(role)
    }

    /// The recording is on `role` now.
    fn moved_to(&mut self, role: Role) {
        self.current = role;
        self.health = Health::default();
        self.switcher.reset();
    }
}

/// What the app is told about the GPU in use.
fn status(setup: &Setup, role: Role) -> CaptureGpu {
    CaptureGpu {
        name: setup.cards.name(role).to_string(),
        high_performance: role == Role::HighPerformance,
        high_performance_failed: setup.blocked,
    }
}

/// Runs until this engine should hand over; the code to end with.
pub async fn watch(service: Arc<Mutex<EngineService>>, setup: Setup) -> u8 {
    let mut watcher = Watcher::new(setup);
    loop {
        tokio::time::sleep(LOOK_EVERY).await;
        let view = service.lock().await.gpu_view();
        match watcher.look(&view, Instant::now()) {
            Action::Stay => {}
            Action::Handover(code) => return code,
            Action::Move(role) => {
                let adapter = watcher.setup.adapter_for(role);
                {
                    let mut service = service.lock().await;
                    service.set_capture_adapter(adapter);
                    service.set_capture_gpu(status(&watcher.setup, role));
                }
                info!(gpu = watcher.setup.cards.name(role), "recording GPU");
                watcher.moved_to(role);
            }
        }
    }
}

#[cfg(test)]
mod tests;
