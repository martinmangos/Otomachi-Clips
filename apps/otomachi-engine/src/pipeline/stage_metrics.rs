//! Per-stage timings for benchmarking (ADR-035). Off unless the
//! `OTOMACHI_METRICS` environment variable names a file: then the pipeline
//! appends one JSON line per second. Nothing is written per frame.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::StatsSnapshot;

const VARIABLE: &str = "OTOMACHI_METRICS";
const TRACE_VARIABLE: &str = "OTOMACHI_METRICS_TRACE";
const INTERVAL: Duration = Duration::from_secs(1);

/// A part of the pipeline thread's work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// Converting and encoding one frame.
    Encode,
    /// The clip thumbnail, when it is due.
    Thumbnail,
    /// Handing packets to the service.
    Emit,
}

impl Stage {
    const fn name(self) -> &'static str {
        match self {
            Self::Encode => "encode",
            Self::Thumbnail => "thumbnail",
            Self::Emit => "emit",
        }
    }
}

/// `{count, mean_ms, p99_ms, max_ms}` of one interval's samples.
fn describe(samples: &mut [f64]) -> serde_json::Value {
    samples.sort_by(f64::total_cmp);
    let count = samples.len();
    let rank = (count * 99).div_ceil(100).clamp(1, count);
    serde_json::json!({
        "count": count,
        "mean_ms": samples.iter().sum::<f64>() / count as f64,
        "p99_ms": samples[rank - 1],
        "max_ms": samples[count - 1],
    })
}

/// What the grid did with a slot or a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pacing {
    /// A new frame filled a slot.
    Frame,
    /// The deadline passed: the previous frame filled the slot.
    Repeat,
    /// A hole before a new frame was filled with the previous one.
    Backfill,
    /// A new frame arrived for a slot already filled, and was dropped.
    Drop,
}

/// The recorder of one pipeline.
pub struct StageMetrics {
    out: BufWriter<File>,
    since: Instant,
    previous: StatsSnapshot,
    previous_deliveries: u64,
    samples: BTreeMap<Stage, Vec<f64>>,
    /// `[kind, now_us, pts_us, due_us]` on the video timeline, only with
    /// `OTOMACHI_METRICS_TRACE=1`.
    trace: Option<Vec<(u8, i64, i64, i64)>>,
    /// What the capture did with each frame Windows handed it, also only
    /// while tracing; see `otomachi_capture_win::JournalEntry`.
    captured: Vec<[i64; 3]>,
}

impl StageMetrics {
    /// `None` unless benchmarking asked for it.
    #[must_use]
    pub fn from_environment(now: StatsSnapshot) -> Option<Self> {
        let path = std::env::var_os(VARIABLE)?;
        Self::create(Path::new(&path), now)
            .map_err(|error| tracing::warn!(%error, "stage metrics disabled"))
            .ok()
    }

    fn create(path: &Path, now: StatsSnapshot) -> std::io::Result<Self> {
        let file = File::options().create(true).append(true).open(path)?;
        Ok(Self {
            out: BufWriter::new(file),
            since: Instant::now(),
            previous: now,
            previous_deliveries: 0,
            samples: BTreeMap::new(),
            trace: std::env::var_os(TRACE_VARIABLE).map(|_| Vec::new()),
            captured: Vec::new(),
        })
    }

    /// Whether every decision on every frame is wanted.
    #[must_use]
    pub const fn tracing(&self) -> bool {
        self.trace.is_some()
    }

    /// Adds the capture's entries to the interval.
    pub fn captured(&mut self, mut entries: Vec<[i64; 3]>) {
        self.captured.append(&mut entries);
    }

    pub fn record(&mut self, stage: Stage, took: Duration) {
        self.samples
            .entry(stage)
            .or_default()
            .push(took.as_secs_f64() * 1000.0);
    }

    /// One pacing decision, with times in nanoseconds on the video timeline.
    pub fn pacing(&mut self, kind: Pacing, now_ns: i64, pts_ns: i64, due_ns: i64) {
        if let Some(trace) = self.trace.as_mut() {
            trace.push((kind as u8, now_ns / 1000, pts_ns / 1000, due_ns / 1000));
        }
    }

    /// Writes the interval once it is a second old.
    pub fn tick(&mut self, now: StatsSnapshot, deliveries: u64) {
        if self.since.elapsed() >= INTERVAL {
            self.flush(now, deliveries);
        }
    }

    fn flush(&mut self, now: StatsSnapshot, deliveries: u64) {
        let stages: serde_json::Map<String, serde_json::Value> = self
            .samples
            .iter_mut()
            .filter(|(_, v)| !v.is_empty())
            .map(|(stage, v)| (stage.name().to_string(), describe(v)))
            .collect();
        let unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let trace = self.trace.as_mut().map(std::mem::take);
        let captured = self.tracing().then(|| std::mem::take(&mut self.captured));
        let line = serde_json::json!({
            "unix_ms": unix_ms,
            "trace": trace,
            "captured": captured,
            "stages": stages,
            "skipped_slots": now.skipped_slots.saturating_sub(self.previous.skipped_slots),
            "slow_encodes": now.slow_encodes.saturating_sub(self.previous.slow_encodes),
            "frames_encoded": now.frames_encoded.saturating_sub(self.previous.frames_encoded),
            "frames_captured": now.frames_captured.saturating_sub(self.previous.frames_captured),
            // What Windows delivered, wanted or not.
            "deliveries": deliveries.saturating_sub(self.previous_deliveries),
        });
        // A full disk only costs the benchmark its data.
        let _ = writeln!(self.out, "{line}").and_then(|()| self.out.flush());
        self.samples.values_mut().for_each(Vec::clear);
        self.previous = now;
        self.previous_deliveries = deliveries;
        self.since = Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interval_is_one_line_with_counts_and_deltas() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.jsonl");
        let mut metrics = StageMetrics::create(&path, StatsSnapshot::default()).unwrap();
        for ms in 1..=100 {
            metrics.record(Stage::Encode, Duration::from_millis(ms));
        }
        let now = StatsSnapshot {
            frames_encoded: 100,
            skipped_slots: 2,
            ..StatsSnapshot::default()
        };
        metrics.flush(now, 150);
        metrics.flush(now, 150);
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines[0]["stages"]["encode"]["count"], 100);
        assert_eq!(lines[0]["stages"]["encode"]["p99_ms"], 99.0);
        assert_eq!(lines[0]["skipped_slots"], 2);
        assert_eq!(lines[0]["deliveries"], 150);
        assert_eq!(lines[1]["deliveries"], 0);
        // Not tracing: no per-frame data at all.
        assert!(lines[0]["trace"].is_null() && lines[0]["captured"].is_null());
        // Deltas, and no stage without samples.
        assert_eq!(lines[1]["skipped_slots"], 0);
        assert!(lines[1]["stages"].as_object().unwrap().is_empty());
    }

    #[test]
    fn while_tracing_each_line_has_the_frames_of_its_interval() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.jsonl");
        let mut metrics = StageMetrics::create(&path, StatsSnapshot::default()).unwrap();
        metrics.trace = Some(Vec::new());
        metrics.captured(vec![[1, 100, 105]]);
        metrics.captured(vec![[0, 200, 205]]);
        metrics.flush(StatsSnapshot::default(), 2);
        metrics.flush(StatsSnapshot::default(), 2);
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(
            lines[0]["captured"],
            serde_json::json!([[1, 100, 105], [0, 200, 205]])
        );
        assert_eq!(lines[1]["captured"], serde_json::json!([]));
    }
}
