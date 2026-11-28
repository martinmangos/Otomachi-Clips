//! Versioned scenario files (`benchmarks/scenarios/*.toml`).

use std::path::Path;

use serde::{Deserialize, Serialize};

/// What runs next to the workload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Condition {
    /// Workload alone.
    A,
    /// Engine running with Instant Replay off.
    B,
    /// The previous engine (`--previous-engine`) recording.
    C,
    /// The engine under test recording.
    D,
}

impl Condition {
    pub const fn label(self) -> &'static str {
        match self {
            Self::A => "A: sin motor",
            Self::B => "B: motor sin grabar",
            Self::C => "C: motor anterior grabando",
            Self::D => "D: motor nuevo grabando",
        }
    }

    pub const fn records(self) -> bool {
        matches!(self, Self::C | Self::D)
    }
}

/// One workload shape.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Load {
    pub name: String,
    /// `default`, `high-performance` or `minimum-power`.
    pub adapter: String,
    pub width: u32,
    pub height: u32,
    /// 0 = uncapped.
    pub fps: u32,
    /// GPU time per frame to calibrate to; the iterations found are then fixed
    /// for every condition and repetition.
    pub target_gpu_ms: f64,
    #[serde(default)]
    pub cpu_us: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineSettings {
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub codec: String,
    /// Records the PC's own sound: off by default so benchmark clips never
    /// hold the user's audio.
    #[serde(default)]
    pub audio: bool,
    /// Records the primary screen (the app's default source) instead of the
    /// workload's window. Every load must then cover it (width and height 0),
    /// so clips hold nothing but the workload.
    #[serde(default)]
    pub monitor: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scenario {
    pub name: String,
    pub repetitions: u32,
    pub warmup_seconds: u64,
    pub measure_seconds: u64,
    pub replay_seconds: u32,
    pub calibrate_seconds: u64,
    /// Order of conditions is shuffled per repetition with this seed.
    pub seed: u64,
    pub conditions: Vec<Condition>,
    pub loads: Vec<Load>,
    pub engine: EngineSettings,
}

impl Scenario {
    /// # Errors
    /// Unreadable files, invalid TOML or values that cannot be measured.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let scenario: Self = toml::from_str(&text).map_err(|e| e.to_string())?;
        scenario.validate()?;
        Ok(scenario)
    }

    fn validate(&self) -> Result<(), String> {
        let checks = [
            (self.repetitions >= 1, "repetitions must be at least 1"),
            (
                self.measure_seconds >= 5,
                "measure_seconds must be at least 5",
            ),
            (
                self.warmup_seconds + self.measure_seconds <= 600,
                "one trial must last at most 10 minutes",
            ),
            (!self.conditions.is_empty(), "no conditions"),
            (!self.loads.is_empty(), "no loads"),
            (
                !self.engine.monitor || self.loads.iter().all(|l| l.width == 0 && l.height == 0),
                "recording the screen needs loads that cover it (width = 0, height = 0)",
            ),
            (
                u64::from(self.replay_seconds) <= self.measure_seconds,
                "the replay must fit in the measured window",
            ),
            (
                self.replay_seconds <= 60,
                "the app keeps at most 60 s of replay (ADR-027)",
            ),
        ];
        match checks.iter().find(|(ok, _)| !ok) {
            Some((_, message)) => Err((*message).to_string()),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_versioned_scenarios_load() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks/scenarios");
        let mut found = 0;
        for entry in std::fs::read_dir(root).expect("scenario folder") {
            let path = entry.expect("entry").path();
            Scenario::load(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            found += 1;
        }
        assert!(found >= 2);
    }
}
