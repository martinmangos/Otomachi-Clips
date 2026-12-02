//! Reading the GPU counters as what [`decide`](super::decide) asks about.

use std::collections::HashMap;

use super::Role;
use super::decide::{Load, Observation};

/// One engine of one adapter used by one process, as Windows counts it.
#[derive(Debug, Clone, PartialEq)]
pub struct Use {
    pub pid: u32,
    /// The adapter as the counters name it.
    pub adapter: String,
    /// Whether it is a 3D engine: what drawing uses.
    pub drawing: bool,
    pub percent: f64,
}

/// The two adapters, as the counters name them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapters {
    pub high_performance: String,
    pub power_saving: String,
}

/// What is being recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recorded {
    /// The processes of the program; empty while it is not running.
    Program(Vec<u32>),
    /// A screen, and the GPU Windows says drives it.
    Screen { driven_by: Option<Role> },
}

/// Programs whose use of a GPU says nothing about where a game draws: Windows'
/// compositor, which also works for the recorder, and ourselves.
fn is_bystander(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(name.as_str(), "dwm.exe" | "csrss.exe") || name.starts_with("otomachi")
}

#[must_use]
pub fn observe(
    uses: &[Use],
    names: &HashMap<u32, String>,
    recorded: &Recorded,
    adapters: &Adapters,
) -> Observation {
    let drawing = uses.iter().filter(|u| u.drawing);
    match recorded {
        Recorded::Program(pids) if pids.is_empty() => Observation::Program(None),
        Recorded::Program(pids) => {
            let mut load = Load::default();
            for used in drawing.filter(|u| pids.contains(&u.pid)) {
                if used.adapter == adapters.high_performance {
                    load.high_performance += used.percent;
                } else if used.adapter == adapters.power_saving {
                    load.power_saving += used.percent;
                }
            }
            Observation::Program(Some(load))
        }
        Recorded::Screen { driven_by } => {
            let mut by_program: HashMap<u32, f64> = HashMap::new();
            for used in drawing.filter(|u| u.adapter == adapters.high_performance) {
                // A process gone between the two readings has no name: skipped.
                if names.get(&used.pid).is_some_and(|n| !is_bystander(n)) {
                    *by_program.entry(used.pid).or_default() += used.percent;
                }
            }
            Observation::Screen {
                busiest_on_high_performance: by_program.into_values().fold(0.0, f64::max),
                driven_by: *driven_by,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HIGH: &str = "0x0000f6a8";
    const LOW: &str = "0x0000f281";

    fn used(pid: u32, adapter: &str, drawing: bool, percent: f64) -> Use {
        Use {
            pid,
            adapter: adapter.to_string(),
            drawing,
            percent,
        }
    }

    fn adapters() -> Adapters {
        Adapters {
            high_performance: HIGH.to_string(),
            power_saving: LOW.to_string(),
        }
    }

    fn names() -> HashMap<u32, String> {
        [
            (1, "Game.exe"),
            (2, "dwm.exe"),
            (3, "otomachi-engine-gpu.exe"),
            (4, "Chat.exe"),
        ]
        .into_iter()
        .map(|(pid, name)| (pid, name.to_string()))
        .collect()
    }

    #[test]
    fn a_screen_counts_the_busiest_program_but_not_windows_or_ourselves() {
        // As measured while recording from the high-performance GPU.
        let uses = [
            used(1, HIGH, true, 28.0),
            used(1, HIGH, false, 26.0),
            used(2, HIGH, true, 60.0),
            used(3, HIGH, true, 40.0),
            used(4, HIGH, true, 2.0),
            used(4, LOW, true, 90.0),
            used(9, HIGH, true, 99.0),
        ];
        assert_eq!(
            observe(
                &uses,
                &names(),
                &Recorded::Screen {
                    driven_by: Some(Role::HighPerformance)
                },
                &adapters()
            ),
            Observation::Screen {
                busiest_on_high_performance: 28.0,
                driven_by: Some(Role::HighPerformance)
            }
        );
    }

    #[test]
    fn a_program_adds_up_its_processes_on_each_adapter() {
        let uses = [
            used(1, HIGH, true, 20.0),
            used(4, HIGH, true, 5.0),
            used(4, LOW, true, 7.0),
            used(4, LOW, false, 50.0),
            used(2, LOW, true, 70.0),
        ];
        let both = Recorded::Program(vec![1, 4]);
        assert_eq!(
            observe(&uses, &names(), &both, &adapters()),
            Observation::Program(Some(Load {
                high_performance: 25.0,
                power_saving: 7.0
            }))
        );
        let closed = Recorded::Program(Vec::new());
        assert_eq!(
            observe(&uses, &names(), &closed, &adapters()),
            Observation::Program(None)
        );
    }
}
