//! What happened in each phase of a timeline load: what the workload used, the
//! GPU engines meanwhile, and the clip frames showing each phase (ADR-037).

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use otomachi_gpu_workload::timeline::PhaseReport;

use crate::clip::ClipReport;
use crate::counters::{self, Sample};

/// GPU counters of one moment of the window.
pub struct TimedSample {
    pub unix_ms: u64,
    pub counters: Vec<Sample>,
}

/// The GPU samples belong to a phase when taken inside one of its spans, past
/// the first second: a counter averages the interval before it.
const SETTLE_MS: u64 = 1000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PhaseResult {
    pub workload: PhaseReport,
    /// Mean utilisation per GPU engine kind (all adapters), all processes.
    pub gpu_total: BTreeMap<String, f64>,
    /// The same for `OtomachiClips`.
    pub gpu_engine: BTreeMap<String, f64>,
    /// Clip frames whose picture is from this phase, over every clip.
    pub clip_frames: usize,
    pub repeated: usize,
    /// Repeats the phase's own frame rate forces on a clip.
    pub forced: f64,
}

/// `0x0000f281/3D` → `3D`: the same engine kind on every adapter.
fn by_engine_kind(sample: &[Sample], pid: Option<u32>) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    for (key, value) in counters::by_kind(sample, pid) {
        let kind = key.rsplit('/').next().unwrap_or(&key).to_string();
        *out.entry(kind).or_insert(0.0) += value;
    }
    out
}

fn mean_during(
    samples: &[TimedSample],
    spans: &[[u64; 2]],
    pid: Option<u32>,
) -> BTreeMap<String, f64> {
    let inside: Vec<&TimedSample> = samples
        .iter()
        .filter(|s| {
            spans
                .iter()
                .any(|[from, to]| s.unix_ms >= from + SETTLE_MS && s.unix_ms <= *to)
        })
        .collect();
    let mut sums: BTreeMap<String, f64> = BTreeMap::new();
    for sample in &inside {
        for (kind, value) in by_engine_kind(&sample.counters, pid) {
            *sums.entry(kind).or_default() += value;
        }
    }
    sums.into_iter()
        .map(|(kind, sum)| (kind, sum / inside.len().max(1) as f64))
        .filter(|(_, v)| *v >= 0.5)
        .collect()
}

/// Workload frame → phase, from the workload's frame log.
fn phase_of_frames(frame_log: &Path) -> HashMap<u32, usize> {
    let Ok(text) = std::fs::read_to_string(frame_log) else {
        return HashMap::new();
    };
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let frame = line.split(',').next()?.parse().ok()?;
            let phase = line.rsplit(',').next()?.parse().ok()?;
            Some((frame, phase))
        })
        .collect()
}

/// Clip frames and repeats of each phase.
fn clip_frames(
    clips: &[&ClipReport],
    phase_of: &HashMap<u32, usize>,
    phases: usize,
) -> Vec<(usize, usize)> {
    let mut out = vec![(0, 0); phases];
    for clip in clips {
        let mut last = None;
        for number in &clip.markers {
            let repeat = last == Some(number);
            last = Some(number);
            if let Some(slot) = phase_of.get(number).and_then(|&p| out.get_mut(p)) {
                slot.0 += 1;
                slot.1 += usize::from(repeat);
            }
        }
    }
    out
}

pub struct Inputs<'a> {
    pub reports: &'a [PhaseReport],
    pub samples: &'a [TimedSample],
    pub engine_pid: Option<u32>,
    pub clips: &'a [&'a ClipReport],
    pub frame_log: &'a Path,
    pub clip_fps: u32,
}

pub fn results(inputs: &Inputs<'_>) -> Vec<PhaseResult> {
    if inputs.reports.is_empty() {
        return Vec::new();
    }
    let counted = clip_frames(
        inputs.clips,
        &phase_of_frames(inputs.frame_log),
        inputs.reports.len(),
    );
    inputs
        .reports
        .iter()
        .zip(counted)
        .map(|(report, (frames, repeated))| PhaseResult {
            gpu_total: mean_during(inputs.samples, &report.spans_unix_ms, None),
            gpu_engine: inputs.engine_pid.map_or_else(BTreeMap::new, |pid| {
                mean_during(inputs.samples, &report.spans_unix_ms, Some(pid))
            }),
            clip_frames: frames,
            repeated,
            forced: (1.0 - report.avg_fps / f64::from(inputs.clip_fps.max(1))).max(0.0),
            workload: report.clone(),
        })
        .collect()
}

fn engines(map: &BTreeMap<String, f64>) -> String {
    let mut parts: Vec<_> = map.iter().collect();
    parts.sort_by(|a, b| b.1.total_cmp(a.1));
    parts
        .iter()
        .take(4)
        .map(|(kind, value)| format!("{kind} {value:.0}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// One table per trial condition, averaged over its repetitions.
pub fn table(out: &mut String, label: &str, trials: &[&[PhaseResult]]) {
    let Some(first) = trials.first() else {
        return;
    };
    if first.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "\n**Fases, {label}** ({} pruebas)\n\n| Fase | FPS | p99 ms | GPU ms | CPU carga % | Memoria de video MB | GPU total % | OtomachiClips % | Repetidos / obligados |\n|---|---|---|---|---|---|---|---|---|",
        trials.len()
    );
    for (index, phase) in first.iter().enumerate() {
        let rows: Vec<&PhaseResult> = trials.iter().filter_map(|t| t.get(index)).collect();
        let mean = |f: &dyn Fn(&PhaseResult) -> f64| {
            rows.iter().map(|r| f(r)).sum::<f64>() / rows.len() as f64
        };
        let frames: usize = rows.iter().map(|r| r.clip_frames).sum();
        let repeated: usize = rows.iter().map(|r| r.repeated).sum();
        let clip = if frames == 0 {
            "—".to_string()
        } else {
            format!(
                "{:.2} % / {:.2} %",
                100.0 * repeated as f64 / frames as f64,
                100.0 * mean(&|r| r.forced)
            )
        };
        let _ = writeln!(
            out,
            "| {} | {:.0} | {:.1} | {:.1} | {:.0} | {:.0} | {} | {} | {clip} |",
            phase.workload.name,
            mean(&|r| r.workload.avg_fps),
            mean(&|r| r.workload.frame_ms.p99),
            mean(&|r| r.workload.gpu_ms_median),
            mean(&|r| r.workload.cpu_percent_of_core),
            mean(&|r| r.workload.video_memory_mb as f64),
            engines(&phase.gpu_total),
            engines(&phase.gpu_engine),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeats_belong_to_the_phase_of_the_picture() {
        let phase_of: HashMap<u32, usize> = [(1, 0), (2, 0), (3, 1), (4, 1)].into_iter().collect();
        let clip = ClipReport {
            markers: vec![1, 2, 2, 3, 3, 3, 4, 99],
            ..ClipReport::default()
        };
        assert_eq!(clip_frames(&[&clip], &phase_of, 2), [(3, 1), (4, 2)]);
    }

    #[test]
    fn gpu_samples_count_only_well_inside_their_phase() {
        let sample = |unix_ms, percent| TimedSample {
            unix_ms,
            counters: vec![
                counters::parse_instance(
                    "pid_7_luid_0x00000000_0x0000F281_phys_0_eng_0_engtype_3D",
                    percent,
                )
                .expect("instance"),
            ],
        };
        let samples = [
            sample(500, 90.0),
            sample(2500, 40.0),
            sample(3500, 60.0),
            sample(9000, 5.0),
        ];
        let mean = mean_during(&samples, &[[1000, 4000]], None);
        assert!((mean["3D"] - 50.0).abs() < 1e-9, "{mean:?}");
        assert!(mean_during(&samples, &[[1000, 4000]], Some(8)).is_empty());
    }
}
