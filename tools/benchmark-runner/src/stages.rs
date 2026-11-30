//! The engine's stage timings (`OTOMACHI_METRICS`): JSON lines, one per
//! interval, read back for the measured window.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
struct Stage {
    count: u64,
    mean_ms: f64,
    p99_ms: f64,
    max_ms: f64,
}

#[derive(Debug, Deserialize)]
struct Line {
    unix_ms: u128,
    stages: BTreeMap<String, Stage>,
    skipped_slots: u64,
    slow_encodes: u64,
    frames_encoded: u64,
    #[serde(default)]
    frames_captured: u64,
    #[serde(default)]
    deliveries: u64,
}

/// A stage over the whole window.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StageTotal {
    pub count: u64,
    pub mean_ms: f64,
    /// The worst per-interval p99: not the p99 of the window.
    pub worst_p99_ms: f64,
    pub max_ms: f64,
}

/// One metrics interval of the engine and its slowest stage, to find stalls.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Interval {
    pub unix_ms: u64,
    pub deliveries: u64,
    pub frames_encoded: u64,
    pub skipped_slots: u64,
    pub slow_encodes: u64,
    pub worst_stage: String,
    pub worst_ms: f64,
}

/// The intervals written between `from` and `to`, in order.
pub fn intervals(path: &Path, from: u64, to: u64) -> Vec<Interval> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str::<Line>(line).ok())
        .filter(|line| (u128::from(from)..=u128::from(to)).contains(&line.unix_ms))
        .map(|line| {
            let worst = line
                .stages
                .iter()
                .max_by(|a, b| a.1.max_ms.total_cmp(&b.1.max_ms));
            Interval {
                unix_ms: u64::try_from(line.unix_ms).unwrap_or(u64::MAX),
                deliveries: line.deliveries,
                frames_encoded: line.frames_encoded,
                skipped_slots: line.skipped_slots,
                slow_encodes: line.slow_encodes,
                worst_stage: worst.map_or_else(String::new, |(name, _)| name.clone()),
                worst_ms: worst.map_or(0.0, |(_, stage)| stage.max_ms),
            }
        })
        .collect()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Pipeline {
    pub stages: BTreeMap<String, StageTotal>,
    pub skipped_slots: u64,
    pub slow_encodes: u64,
    pub frames_encoded: u64,
    /// Frames the pipeline took from the capture.
    #[serde(default)]
    pub frames_captured: u64,
    /// Frames Windows delivered to the capture, wanted or not.
    #[serde(default)]
    pub deliveries: u64,
}

fn add(total: &mut StageTotal, stage: &Stage) {
    let count = total.count + stage.count;
    if count > 0 {
        total.mean_ms = total
            .mean_ms
            .mul_add(total.count as f64, stage.mean_ms * stage.count as f64)
            / count as f64;
    }
    total.count = count;
    total.worst_p99_ms = total.worst_p99_ms.max(stage.p99_ms);
    total.max_ms = total.max_ms.max(stage.max_ms);
}

/// Sums the intervals that ended inside `[from, to]` (Unix milliseconds).
/// `None` when the engine wrote none, e.g. an engine without this feature.
pub fn window(path: &Path, from: u128, to: u128) -> Option<Pipeline> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut out = Pipeline::default();
    let mut lines = 0;
    for line in text
        .lines()
        .filter_map(|l| serde_json::from_str::<Line>(l).ok())
    {
        if line.unix_ms < from || line.unix_ms > to {
            continue;
        }
        lines += 1;
        out.skipped_slots += line.skipped_slots;
        out.slow_encodes += line.slow_encodes;
        out.frames_encoded += line.frames_encoded;
        out.frames_captured += line.frames_captured;
        out.deliveries += line.deliveries;
        for (name, stage) in &line.stages {
            add(out.stages.entry(name.clone()).or_default(), stage);
        }
    }
    (lines > 0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intervals_inside_the_window_are_combined() {
        let dir = std::env::temp_dir().join(format!("otomachi-stages-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.jsonl");
        let line = |t: u32, mean: f64, p99: f64| {
            format!(
                "{{\"unix_ms\":{t},\"skipped_slots\":1,\"slow_encodes\":2,\"frames_encoded\":60,\
                 \"stages\":{{\"encode\":{{\"count\":10,\"mean_ms\":{mean},\"p99_ms\":{p99},\"max_ms\":{p99}}}}}}}\n"
            )
        };
        std::fs::write(
            &path,
            line(1, 100.0, 500.0) + &line(10, 2.0, 4.0) + &line(20, 4.0, 9.0),
        )
        .unwrap();
        let total = window(&path, 5, 25).unwrap();
        let encode = &total.stages["encode"];
        assert_eq!(
            (encode.count, total.skipped_slots, total.frames_encoded),
            (20, 2, 120)
        );
        assert!((encode.mean_ms - 3.0).abs() < 1e-9 && (encode.worst_p99_ms - 9.0).abs() < 1e-9);
        assert!(window(&path, 100, 200).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
