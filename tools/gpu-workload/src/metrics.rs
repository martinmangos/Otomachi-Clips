//! Frame-time statistics with their definitions written down.
//!
//! - **Frame time:** time between two consecutive `Present` calls returning, the
//!   quantity `PresentMon` calls `MsBetweenPresents`. It is not the time on screen.
//! - **Percentile p:** nearest-rank on the sorted samples.
//! - **1% low (FPS):** `1000 / mean(frame times of the slowest 1% of frames)`,
//!   at least one frame. **0.1% low** likewise with 0.1%.
//! - **Stutter:** a frame longer than twice the median and than the median
//!   plus 4 ms.

use serde::{Deserialize, Serialize};

/// Absolute floor over the median for a stutter, in milliseconds.
const STUTTER_FLOOR_MS: f64 = 4.0;

/// Summary of a set of durations in milliseconds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Distribution {
    pub count: usize,
    pub mean: f64,
    pub median: f64,
    pub p95: f64,
    pub p99: f64,
    pub p999: f64,
    pub max: f64,
}

/// Frame-time results of one measurement window.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FrameSummary {
    pub frames: usize,
    pub seconds: f64,
    pub avg_fps: f64,
    pub frame_ms: Distribution,
    pub low1_fps: f64,
    pub low01_fps: f64,
    pub stutters: usize,
}

/// Nearest-rank percentile of sorted samples; 0 for none.
#[must_use]
pub fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = (fraction * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

#[must_use]
pub fn distribution(samples: &[f64]) -> Distribution {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mean = if sorted.is_empty() {
        0.0
    } else {
        sorted.iter().sum::<f64>() / sorted.len() as f64
    };
    Distribution {
        count: sorted.len(),
        mean,
        median: percentile(&sorted, 0.5),
        p95: percentile(&sorted, 0.95),
        p99: percentile(&sorted, 0.99),
        p999: percentile(&sorted, 0.999),
        max: sorted.last().copied().unwrap_or(0.0),
    }
}

/// FPS of the mean frame time of the slowest `fraction` of frames.
fn low_fps(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let count = ((fraction * sorted.len() as f64).ceil() as usize).max(1);
    let slowest = &sorted[sorted.len() - count..];
    1000.0 * count as f64 / slowest.iter().sum::<f64>()
}

#[must_use]
pub fn summarize(frame_ms: &[f64]) -> FrameSummary {
    let mut sorted = frame_ms.to_vec();
    sorted.sort_by(f64::total_cmp);
    let total: f64 = sorted.iter().sum();
    let frame = distribution(frame_ms);
    let limit = (frame.median * 2.0).max(frame.median + STUTTER_FLOOR_MS);
    FrameSummary {
        frames: sorted.len(),
        seconds: total / 1000.0,
        avg_fps: if total > 0.0 {
            1000.0 * sorted.len() as f64 / total
        } else {
            0.0
        },
        low1_fps: low_fps(&sorted, 0.01),
        low01_fps: low_fps(&sorted, 0.001),
        stutters: sorted.iter().filter(|ms| **ms > limit).count(),
        frame_ms: frame,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_use_the_nearest_rank() {
        let samples: Vec<f64> = (1..=100).map(f64::from).collect();
        assert!((percentile(&samples, 0.5) - 50.0).abs() < f64::EPSILON);
        assert!((percentile(&samples, 0.99) - 99.0).abs() < f64::EPSILON);
        assert!((percentile(&samples, 1.0) - 100.0).abs() < f64::EPSILON);
        assert!(percentile(&[], 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn lows_average_the_slowest_frames_and_stutters_need_a_real_spike() {
        // 990 frames of 10 ms and 10 of 50 ms.
        let mut frames = vec![10.0; 990];
        frames.extend([50.0; 10]);
        let s = summarize(&frames);
        assert!((s.avg_fps - 96.15).abs() < 0.01, "{}", s.avg_fps);
        assert!((s.low1_fps - 20.0).abs() < 1e-9);
        assert!((s.low01_fps - 20.0).abs() < 1e-9);
        assert_eq!(s.stutters, 10);
        // 13 ms over a 10 ms median is noise, not a stutter.
        assert_eq!(summarize(&[10.0, 10.0, 10.0, 13.0]).stutters, 0);
    }
}
