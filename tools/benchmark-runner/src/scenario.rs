//! Versioned scenario files (`benchmarks/scenarios/*.toml`).

use std::path::Path;

use serde::{Deserialize, Serialize};

use otomachi_gpu_workload::timeline::Timeline;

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
    /// Another recorder (`--external`), for example OBS.
    E,
    // The engine under test cut after one stage (ADR-044).
    /// Receives and chooses frames, and gives them back at once.
    Acquire,
    /// Also holds them, as when recording.
    Retain,
    /// Also converts each slot's frame to NV12.
    Convert,
    /// Encodes two pictures converted once, with the capture nearly stopped.
    Prepared,
    /// Converts and encodes two frames, with the capture nearly stopped.
    Still,
    // D with a fixed MinUpdateInterval (ADR-044).
    /// 15 ms: Windows delivers about one frame per recorded frame, or fewer.
    Wide,
    /// 1 ms: every composition.
    Dense,
    /// 13.9 ms: two and a half compositions at 180 Hz (ADR-048).
    Mid,
    // The build that runs on the high-performance GPU (ADR-045).
    /// Captures, converts and encodes there.
    HighAll,
    /// Captures and converts on the power-saving GPU, encodes on the other.
    Split,
}

impl Condition {
    pub const fn label(self) -> &'static str {
        match self {
            Self::A => "A: sin motor",
            Self::B => "B: motor sin grabar",
            Self::C => "C: motor anterior grabando",
            Self::D => "D: motor nuevo grabando",
            Self::E => "E: otra grabadora",
            Self::Acquire => "Acquire: recibe y devuelve",
            Self::Retain => "Retain: recibe y retiene",
            Self::Convert => "Convert: captura y convierte",
            Self::Prepared => "Prepared: solo codifica",
            Self::Still => "Still: convierte y codifica, sin capturar",
            Self::Wide => "Wide: graba pidiendo entregas cada 15 ms",
            Self::Dense => "Dense: graba pidiendo cada composición",
            Self::Mid => "Mid: graba pidiendo entregas cada 13,9 ms",
            Self::HighAll => "HighAll: graba todo en la GPU de alto rendimiento",
            Self::Split => "Split: convierte en la de ahorro, codifica en la otra",
        }
    }

    /// Every condition, in the order reports show them.
    pub const ALL: [Self; 15] = [
        Self::A,
        Self::B,
        Self::Acquire,
        Self::Retain,
        Self::Convert,
        Self::Prepared,
        Self::Still,
        Self::C,
        Self::Wide,
        Self::D,
        Self::Mid,
        Self::Dense,
        Self::HighAll,
        Self::Split,
        Self::E,
    ];

    /// The benchmark-only variable that makes the engine under test run it.
    pub const fn variable(self) -> Option<(&'static str, &'static str)> {
        const CUT: &str = "OTOMACHI_BENCH_CUT";
        const DELIVERY: &str = "OTOMACHI_BENCH_DELIVERY_US";
        match self {
            Self::Acquire => Some((CUT, "acquire")),
            Self::Retain => Some((CUT, "retain")),
            Self::Convert => Some((CUT, "convert")),
            Self::Prepared => Some((CUT, "prepared")),
            Self::Still => Some((CUT, "still")),
            Self::Wide => Some((DELIVERY, "15000")),
            Self::Dense => Some((DELIVERY, "1000")),
            Self::Mid => Some((DELIVERY, "13889")),
            Self::Split => Some(("OTOMACHI_BENCH_ROUTE", "split-gpus")),
            Self::A | Self::B | Self::C | Self::D | Self::E | Self::HighAll => None,
        }
    }

    /// Whether it runs the engine built for the high-performance GPU.
    pub const fn needs_high_performance_engine(self) -> bool {
        matches!(self, Self::HighAll | Self::Split)
    }

    /// Whether the recorder runs with instant replay on.
    pub const fn records(self) -> bool {
        !matches!(self, Self::A | Self::B)
    }

    /// Whether its recording gives clips to save and check.
    pub const fn saves(self) -> bool {
        self.encodes() && !matches!(self, Self::Prepared | Self::Still)
    }

    /// Whether its pipeline gets as far as the encoder's first packet.
    pub const fn encodes(self) -> bool {
        matches!(
            self,
            Self::C
                | Self::D
                | Self::Prepared
                | Self::Still
                | Self::Wide
                | Self::Dense
                | Self::Mid
                | Self::HighAll
                | Self::Split
        )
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
    /// A timeline file, from the repository root: its phases replace `fps` and
    /// `cpu_us` during the trial. Calibration runs without it, and
    /// `target_gpu_ms` is what a phase's `gpu = 1.0` stands for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline: Option<String>,
    /// What the workload draws: `bars` (its default) or `world`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene: Option<String>,
    /// The workload plays audible clicks, timed in `clicks.csv`, to measure
    /// audio/video sync (needs `engine.audio`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clicks: bool,
    /// With `clicks`, the sound also stops for a while every few seconds.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub click_gaps: bool,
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
    /// Clip size: `native` (the source's), `1080p` or `720p`.
    #[serde(default = "native")]
    pub resolution: String,
}

fn native() -> String {
    "native".into()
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

    /// Reads every timeline the loads name, so a bad one fails before the run.
    /// Their paths are relative to `root`.
    pub fn check_timelines(&self, root: &Path) -> Result<(), String> {
        for path in self.loads.iter().filter_map(|l| l.timeline.as_deref()) {
            let text = std::fs::read_to_string(root.join(path))
                .map_err(|e| format!("cannot read timeline {path}: {e}"))?;
            Timeline::parse(&text).map_err(|e| format!("{path}: {e}"))?;
        }
        Ok(())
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
                ["native", "1080p", "720p"].contains(&self.engine.resolution.as_str()),
                "engine.resolution must be native, 1080p or 720p",
            ),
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
            let scenario =
                Scenario::load(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            scenario
                .check_timelines(&repository)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            found += 1;
        }
        assert!(found >= 2);
    }
}
