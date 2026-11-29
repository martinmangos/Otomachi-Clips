//! A load that changes over time: named phases played in order, then again.
//! The same file and seed give the same sequence on every run (ADR-037).

use serde::{Deserialize, Serialize};

use crate::metrics::Distribution;

/// Caps that keep a timeline from hanging the driver or exhausting memory.
pub const MAX_DRAWS: u32 = 20_000;
pub const MAX_PARTICLES: u32 = 2_000_000;
pub const MAX_POST_PASSES: u32 = 24;
/// One texture array of 1024×1024 RGBA8 slices of 4 MB.
pub const MAX_TEXTURE_MB: u32 = 1536;
pub const MAX_STREAM_MB: u32 = 64;
pub const MAX_GPU_FACTOR: f64 = 2.0;
pub const MAX_CPU_US: u64 = 50_000;
pub const MAX_CPU_WORKERS: u32 = 64;
/// A jitter value holds this long, in seconds.
const JITTER_STEP: f64 = 0.25;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Phase {
    pub name: String,
    pub seconds: f64,
    /// Frame limit; 0 = uncapped.
    pub fps: u32,
    /// Per-pixel load, as a multiple of the calibrated one.
    pub gpu: f64,
    /// `gpu` varies by up to this fraction every quarter second.
    pub gpu_jitter: f64,
    /// Busy time of the render thread per frame, in microseconds.
    pub cpu_us: u64,
    /// Small separate draw calls per frame (driver CPU work).
    pub draws: u32,
    /// Particles moved by a compute shader and drawn.
    pub particles: u32,
    /// Full-screen passes between two 16-bit targets (memory bandwidth).
    pub post_passes: u32,
    /// Textures resident and sampled all over the screen.
    pub texture_mb: u32,
    /// Texture data uploaded from the CPU per frame.
    pub upload_mb: u32,
    /// Texture data copied on the GPU per frame.
    pub copy_mb: u32,
    /// Background threads, each busy `cpu_duty` of the time.
    pub cpu_workers: u32,
    pub cpu_duty: f64,
    /// Compiles a new shader on the render thread when the phase starts.
    pub compile: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timeline {
    pub name: String,
    #[serde(default)]
    pub seed: u64,
    pub phases: Vec<Phase>,
}

/// What one phase actually used, over every lap measured.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PhaseReport {
    pub name: String,
    pub fps_limit: u32,
    pub frames: usize,
    pub seconds: f64,
    pub avg_fps: f64,
    pub frame_ms: Distribution,
    pub gpu_ms_median: f64,
    /// Of this process, workers included.
    pub cpu_percent_of_core: f64,
    /// Video memory of this process, shared memory included.
    pub video_memory_mb: u64,
    /// When the phase ran, to match other measurements against it.
    pub spans_unix_ms: Vec<[u64; 2]>,
}

/// Where a moment falls: the phase, how many whole loops ran, and the load.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Moment {
    pub phase: usize,
    pub lap: u64,
    /// `gpu` with this quarter second's jitter.
    pub gpu: f64,
}

/// A value in [-1, 1] for step `n` of `seed` (`SplitMix64`).
fn noise(seed: u64, n: u64) -> f64 {
    let mut x = seed
        .wrapping_add(n.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x >> 11) as f64 / (1u64 << 52) as f64 - 1.0
}

impl Timeline {
    /// # Errors
    /// Invalid TOML, unknown keys or values outside the safety caps.
    pub fn parse(text: &str) -> Result<Self, String> {
        let timeline: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        timeline.validate()?;
        Ok(timeline)
    }

    fn validate(&self) -> Result<(), String> {
        if self.phases.is_empty() {
            return Err("a timeline needs phases".into());
        }
        for p in &self.phases {
            let checks = [
                (!p.name.is_empty(), "every phase needs a name"),
                (p.seconds >= 0.5, "a phase lasts at least 0.5 s"),
                ((0.0..=MAX_GPU_FACTOR).contains(&p.gpu), "gpu out of range"),
                (
                    (0.0..=1.0).contains(&p.gpu_jitter),
                    "gpu_jitter out of range",
                ),
                (p.cpu_us <= MAX_CPU_US, "cpu_us too long"),
                (p.draws <= MAX_DRAWS, "too many draws"),
                (p.particles <= MAX_PARTICLES, "too many particles"),
                (p.post_passes <= MAX_POST_PASSES, "too many post passes"),
                (p.texture_mb <= MAX_TEXTURE_MB, "too much texture memory"),
                (p.upload_mb <= MAX_STREAM_MB, "too much upload per frame"),
                (p.copy_mb <= MAX_STREAM_MB, "too much copy per frame"),
                (p.cpu_workers <= MAX_CPU_WORKERS, "too many CPU workers"),
                ((0.0..=1.0).contains(&p.cpu_duty), "cpu_duty out of range"),
            ];
            if let Some((_, message)) = checks.iter().find(|(ok, _)| !ok) {
                return Err(format!("phase {}: {message}", p.name));
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn period(&self) -> f64 {
        self.phases.iter().map(|p| p.seconds).sum()
    }

    /// The moment `seconds` after the start.
    #[must_use]
    pub fn at(&self, seconds: f64) -> Moment {
        let period = self.period();
        let lap = (seconds / period).floor().max(0.0) as u64;
        let mut left = (seconds - lap as f64 * period).max(0.0);
        let mut phase = 0;
        for (index, p) in self.phases.iter().enumerate() {
            phase = index;
            if left < p.seconds {
                break;
            }
            left -= p.seconds;
        }
        let p = &self.phases[phase];
        // Jitter steps count from the start of the loop: every lap is the same.
        let step = ((seconds - lap as f64 * period) / JITTER_STEP).max(0.0) as u64;
        let gpu = p.gpu * (1.0 + p.gpu_jitter * noise(self.seed, step));
        Moment {
            phase,
            lap,
            gpu: gpu.clamp(0.0, MAX_GPU_FACTOR),
        }
    }

    /// The largest value any phase asks for, for resources made once.
    #[must_use]
    pub fn most(&self, value: impl Fn(&Phase) -> u32) -> u32 {
        self.phases.iter().map(value).max().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = r#"
        name = "t"
        seed = 7
        [[phases]]
        name = "calm"
        seconds = 4
        fps = 60
        gpu = 0.3
        [[phases]]
        name = "burst"
        seconds = 2
        gpu = 1.0
        gpu_jitter = 0.5
        particles = 1000
    "#;

    #[test]
    fn phases_play_in_order_and_loop_with_the_same_jitter() {
        let t = Timeline::parse(TEXT).unwrap();
        assert!((t.period() - 6.0).abs() < 1e-9);
        let calm = t.at(1.0);
        assert_eq!((calm.phase, calm.lap), (0, 0));
        assert!((calm.gpu - 0.3).abs() < 1e-9);
        assert_eq!(
            (t.at(4.0).phase, t.at(5.9).phase, t.at(6.1).phase),
            (1, 1, 0)
        );
        let (first, second) = (t.at(4.6), t.at(10.6));
        assert_eq!((second.lap, second.phase), (1, 1));
        assert!((first.gpu - second.gpu).abs() < 1e-12);
        // Jitter stays within its fraction and actually varies.
        let loads: Vec<f64> = (0..8)
            .map(|k| t.at(4.0 + 0.25 * f64::from(k)).gpu)
            .collect();
        assert!(loads.iter().all(|g| (0.5..=1.5).contains(g)), "{loads:?}");
        assert!(loads.windows(2).any(|w| (w[0] - w[1]).abs() > 0.01));
        assert_eq!(t.most(|p| p.particles), 1000);
    }

    #[test]
    fn dangerous_or_mistyped_values_are_refused() {
        for bad in [
            "name='x'\nphases=[]",
            "name='x'\n[[phases]]\nname='a'\nseconds=1\ntexture_mb=100000",
            "name='x'\n[[phases]]\nname='a'\nseconds=1\ngpu=9",
            "name='x'\n[[phases]]\nname='a'\nseconds=1\nparticle=3",
        ] {
            assert!(Timeline::parse(bad).is_err(), "{bad}");
        }
    }
}
