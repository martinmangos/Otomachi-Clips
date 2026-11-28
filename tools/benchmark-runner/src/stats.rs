//! Summaries across repetitions and paired comparisons against a baseline.
//!
//! The confidence interval of a paired difference is a percentile bootstrap of
//! the per-repetition differences (10 000 resamples, seeded). With few
//! repetitions it is only indicative; the report says how many there were.

use serde::{Deserialize, Serialize};

const RESAMPLES: usize = 10_000;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub n: usize,
    pub mean: f64,
    pub median: f64,
    pub stdev: f64,
    /// Coefficient of variation, %.
    pub cv_percent: f64,
}

pub fn summary(values: &[f64]) -> Summary {
    let n = values.len();
    if n == 0 {
        return Summary::default();
    }
    let mean = values.iter().sum::<f64>() / n as f64;
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let median = f64::midpoint(sorted[(n - 1) / 2], sorted[n / 2]);
    let variance = if n > 1 {
        values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1) as f64
    } else {
        0.0
    };
    let stdev = variance.sqrt();
    Summary {
        n,
        mean,
        median,
        stdev,
        cv_percent: if mean.abs() > f64::EPSILON {
            100.0 * stdev / mean.abs()
        } else {
            0.0
        },
    }
}

/// A small seeded generator (xorshift64*), so reports are reproducible.
pub struct Random(u64);

impl Random {
    pub const fn new(seed: u64) -> Self {
        Self(seed ^ 0x9E37_79B9_7F4A_7C15)
    }

    pub const fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit.max(1) as u64) as usize
    }

    /// Fisher-Yates.
    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, self.below(i + 1));
        }
    }
}

/// A difference `treatment - baseline` over paired repetitions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Paired {
    pub pairs: usize,
    pub mean_difference: f64,
    /// 95 % bootstrap interval of the mean difference.
    pub low: f64,
    pub high: f64,
    /// Mean difference as % of the baseline mean.
    pub percent: f64,
}

impl Paired {
    /// Whether the interval excludes zero: otherwise the change is within the
    /// noise of these repetitions.
    pub fn clear(&self) -> bool {
        self.pairs >= 3 && (self.low > 0.0 || self.high < 0.0)
    }
}

pub fn paired(baseline: &[f64], treatment: &[f64], seed: u64) -> Option<Paired> {
    let differences: Vec<f64> = baseline.iter().zip(treatment).map(|(a, b)| b - a).collect();
    if differences.is_empty() {
        return None;
    }
    let n = differences.len();
    let mean = differences.iter().sum::<f64>() / n as f64;
    let mut random = Random::new(seed);
    let mut means: Vec<f64> = (0..RESAMPLES)
        .map(|_| (0..n).map(|_| differences[random.below(n)]).sum::<f64>() / n as f64)
        .collect();
    means.sort_by(f64::total_cmp);
    let base = baseline.iter().take(n).sum::<f64>() / n as f64;
    Some(Paired {
        pairs: n,
        mean_difference: mean,
        low: means[RESAMPLES / 40],
        high: means[RESAMPLES - 1 - RESAMPLES / 40],
        percent: if base.abs() > f64::EPSILON {
            100.0 * mean / base
        } else {
            0.0
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_and_paired_intervals() {
        let s = summary(&[2.0, 4.0, 6.0, 8.0]);
        assert!((s.median - 5.0).abs() < 1e-12 && (s.mean - 5.0).abs() < 1e-12);
        let clear = paired(&[10.0, 11.0, 10.5], &[12.0, 13.1, 12.4], 1).unwrap();
        assert!(
            clear.clear() && clear.low > 1.8 && clear.high < 2.2,
            "{clear:?}"
        );
        let noise = paired(&[10.0, 12.0, 11.0], &[11.0, 10.0, 12.0], 1).unwrap();
        assert!(!noise.clear(), "{noise:?}");
        assert_eq!(paired(&[], &[], 1), None);
    }

    #[test]
    fn shuffles_are_reproducible_permutations() {
        let order = |seed| {
            let mut items = [0, 1, 2, 3, 4, 5];
            Random::new(seed).shuffle(&mut items);
            items
        };
        assert_eq!(order(7), order(7));
        let mut sorted = order(7);
        sorted.sort_unstable();
        assert_eq!(sorted, [0, 1, 2, 3, 4, 5]);
    }
}
