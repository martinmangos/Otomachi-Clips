//! The Markdown report: medians per condition, paired differences against the
//! baseline, and the clips' verdicts.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::phases::{self, PhaseResult};
use crate::scenario::{Condition, Scenario};
use crate::stats::{self, Paired};
use crate::trial::Trial;

/// Everything a run produced; also the JSON written to disk.
#[derive(Debug, Serialize, Deserialize)]
pub struct Results {
    pub run_id: String,
    pub scenario: Scenario,
    pub inventory: Value,
    pub engines: BTreeMap<String, String>,
    pub calibrations: BTreeMap<String, u32>,
    pub trials: Vec<Trial>,
}

type Metric = (&'static str, fn(&Trial) -> Option<f64>);

fn clips(t: &Trial, f: fn(&crate::trial::SaveStats) -> f64) -> Option<f64> {
    (!t.saves.is_empty()).then(|| t.saves.iter().map(f).sum::<f64>() / t.saves.len() as f64)
}

fn stage(t: &Trial, name: &str, p99: bool) -> Option<f64> {
    let s = t.pipeline.as_ref()?.stages.get(name)?;
    Some(if p99 { s.worst_p99_ms } else { s.mean_ms })
}

const WORKLOAD: [Metric; 9] = [
    ("FPS medio", |t| Some(t.workload.as_ref()?.frames.avg_fps)),
    ("Frame time mediana (ms)", |t| {
        Some(t.workload.as_ref()?.frames.frame_ms.median)
    }),
    ("Frame time p99 (ms)", |t| {
        Some(t.workload.as_ref()?.frames.frame_ms.p99)
    }),
    ("Frame time p99.9 (ms)", |t| {
        Some(t.workload.as_ref()?.frames.frame_ms.p999)
    }),
    ("1% low (FPS)", |t| {
        Some(t.workload.as_ref()?.frames.low1_fps)
    }),
    ("0.1% low (FPS)", |t| {
        Some(t.workload.as_ref()?.frames.low01_fps)
    }),
    ("Tirones", |t| {
        Some(t.workload.as_ref()?.frames.stutters as f64)
    }),
    ("GPU por cuadro, mediana (ms)", |t| {
        Some(t.workload.as_ref()?.gpu_ms.median)
    }),
    ("GPU por cuadro, p99 (ms)", |t| {
        Some(t.workload.as_ref()?.gpu_ms.p99)
    }),
];

const ENGINE: [Metric; 5] = [
    ("CPU del motor (% de un núcleo)", |t| {
        Some(t.engine.as_ref()?.cpu_percent_of_core)
    }),
    ("Working set máx. (MB)", |t| {
        Some(t.engine.as_ref()?.working_set_mb_max)
    }),
    ("Bytes privados máx. (MB)", |t| {
        Some(t.engine.as_ref()?.private_mb_max)
    }),
    ("Handles máx.", |t| {
        Some(f64::from(t.engine.as_ref()?.handles_max))
    }),
    ("Hilos máx.", |t| {
        Some(f64::from(t.engine.as_ref()?.threads_max))
    }),
];

const CAPTURE: [Metric; 12] = [
    ("Huecos sin cuadro (rejilla CFR)", |t| {
        Some(t.pipeline.as_ref()?.skipped_slots as f64)
    }),
    ("Codificaciones lentas", |t| {
        Some(t.pipeline.as_ref()?.slow_encodes as f64)
    }),
    ("Codificar un cuadro, media (ms)", |t| {
        stage(t, "encode", false)
    }),
    ("Codificar un cuadro, peor p99 (ms)", |t| {
        stage(t, "encode", true)
    }),
    ("Miniatura, media (ms)", |t| stage(t, "thumbnail", false)),
    ("Miniatura, peor p99 (ms)", |t| stage(t, "thumbnail", true)),
    ("Entrega de paquetes, peor p99 (ms)", |t| {
        stage(t, "emit", true)
    }),
    ("Cuadros del clip repetidos (%)", |t| {
        clips(t, |s| {
            100.0 * s.clip.sequence.repeated as f64 / s.clip.sequence.frames.max(1) as f64
        })
    }),
    ("Cuadros de origen perdidos (%)", |t| {
        clips(t, |s| {
            let seen = s.clip.sequence.frames - s.clip.sequence.repeated;
            100.0 * s.clip.sequence.missed as f64
                / (seen as f64 + s.clip.sequence.missed as f64).max(1.0)
        })
    }),
    ("Mayor hueco (cuadros de origen)", |t| {
        clips(t, |s| f64::from(s.clip.sequence.longest_gap))
    }),
    ("Guardar clip (ms)", |t| clips(t, |s| s.latency_ms)),
    ("Duración del clip (s)", |t| {
        clips(t, |s| s.clip.duration_seconds)
    }),
];

/// Values of a metric for one condition, indexed by repetition.
fn values(trials: &[&Trial], condition: Condition, metric: Metric) -> BTreeMap<u32, f64> {
    trials
        .iter()
        .filter(|t| t.condition == condition)
        .filter_map(|t| Some((t.repetition, (metric.1)(t)?)))
        .collect()
}

fn compare(base: &BTreeMap<u32, f64>, other: &BTreeMap<u32, f64>, seed: u64) -> Option<Paired> {
    let (a, b): (Vec<f64>, Vec<f64>) = base
        .iter()
        .filter_map(|(rep, a)| Some((*a, *other.get(rep)?)))
        .unzip();
    stats::paired(&a, &b, seed)
}

fn change(p: &Paired) -> String {
    let verdict = if p.pairs < 3 {
        " (pocas repeticiones)"
    } else if p.clear() {
        " **claro**"
    } else {
        " (ruido)"
    };
    format!(
        "{:+.3} [{:+.3}, {:+.3}] {:+.1} %{verdict}",
        p.mean_difference, p.low, p.high, p.percent
    )
}

fn table(
    out: &mut String,
    results: &Results,
    trials: &[&Trial],
    metrics: &[Metric],
    pairs: &[(Condition, Condition)],
) {
    let conditions: BTreeSet<&str> = trials.iter().map(|t| t.condition.label()).collect();
    let ordered: Vec<Condition> = Condition::ALL
        .into_iter()
        .filter(|c| conditions.contains(c.label()))
        .collect();
    let mut header = String::from("| Métrica |");
    for c in &ordered {
        let _ = write!(header, " {c:?} |");
    }
    let pairs: Vec<_> = pairs
        .iter()
        .filter(|(a, b)| ordered.contains(a) && ordered.contains(b))
        .collect();
    for (a, b) in &pairs {
        let _ = write!(header, " {b:?} − {a:?} (media, IC 95 %) |");
    }
    let _ = writeln!(out, "{header}");
    let _ = writeln!(out, "|{}", "---|".repeat(1 + ordered.len() + pairs.len()));
    for metric in metrics {
        let per: Vec<_> = ordered
            .iter()
            .map(|c| values(trials, *c, *metric))
            .collect();
        if per.iter().all(BTreeMap::is_empty) {
            continue;
        }
        let _ = write!(out, "| {} |", metric.0);
        for v in &per {
            let s = stats::summary(&v.values().copied().collect::<Vec<_>>());
            if s.n == 0 {
                let _ = write!(out, " — |");
            } else {
                let _ = write!(out, " {:.2} (CV {:.0} %) |", s.median, s.cv_percent);
            }
        }
        for (a, b) in &pairs {
            let base = values(trials, *a, *metric);
            let other = values(trials, *b, *metric);
            let cell = compare(&base, &other, results.scenario.seed)
                .map_or_else(|| "—".into(), |p| change(&p));
            let _ = write!(out, " {cell} |");
        }
        let _ = writeln!(out);
    }
}

/// Utilisation of one GPU engine in one trial: all processes, the workload,
/// OtomachiClips and Windows' compositor.
type GpuShare = (f64, f64, f64, f64);

fn gpu_table(out: &mut String, trials: &[&Trial]) {
    let mut rows: BTreeMap<(Condition, String), Vec<GpuShare>> = BTreeMap::new();
    for t in trials {
        let keys: BTreeSet<&String> = t.gpu.total.keys().collect();
        for key in keys {
            let get = |m: &BTreeMap<String, f64>| m.get(key).copied().unwrap_or(0.0);
            rows.entry((t.condition, key.clone())).or_default().push((
                get(&t.gpu.total),
                get(&t.gpu.workload),
                get(&t.gpu.engine),
                get(&t.gpu.compositor),
            ));
        }
    }
    let _ = writeln!(
        out,
        "\n| Condición | Motor de GPU | Total % | Carga % | OtomachiClips % | DWM % |"
    );
    let _ = writeln!(out, "|---|---|---|---|---|---|");
    for ((condition, key), samples) in rows {
        let mean =
            |f: fn(&GpuShare) -> f64| samples.iter().map(f).sum::<f64>() / samples.len() as f64;
        let total = mean(|s| s.0);
        if total >= 1.0 {
            let _ = writeln!(
                out,
                "| {condition:?} | {key} | {total:.1} | {:.1} | {:.1} | {:.1} |",
                mean(|s| s.1),
                mean(|s| s.2),
                mean(|s| s.3)
            );
        }
    }
}

fn problems(out: &mut String, trials: &[&Trial]) {
    let failed: Vec<_> = trials.iter().filter(|t| !t.errors.is_empty()).collect();
    let clips: usize = trials.iter().map(|t| t.saves.len()).sum();
    let bad: usize = trials
        .iter()
        .flat_map(|t| &t.saves)
        .filter(|s| !s.clip.failures.is_empty())
        .count();
    let _ = writeln!(out, "\nClips validados: {clips}; con fallos: {bad}.");
    for t in failed {
        let _ = writeln!(
            out,
            "- {:?} repetición {}: {}",
            t.condition,
            t.repetition,
            t.errors.join("; ")
        );
    }
}

/// Which encoder each condition used: one line, or one per different one.
fn encoders(out: &mut String, trials: &[&Trial]) {
    let mut used: BTreeMap<&str, BTreeSet<Condition>> = BTreeMap::new();
    for t in trials {
        if let Some(encoder) = &t.encoder {
            used.entry(encoder).or_default().insert(t.condition);
        }
    }
    if used.len() <= 1 {
        let only = used.keys().next().copied().unwrap_or("—");
        let _ = writeln!(out, "\nEncoder: {only}");
        return;
    }
    let _ = writeln!(out, "\nEncoders:\n");
    for (encoder, conditions) in used {
        let _ = writeln!(out, "- {encoder}: {conditions:?}");
    }
}

pub fn markdown(results: &Results) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "# Benchmark {} — {}",
        results.run_id, results.scenario.name
    );
    let _ = writeln!(
        out,
        "\n{} repeticiones, {} s de calentamiento, {} s medidos, replay de {} s, orden barajado por repetición (semilla {}).",
        results.scenario.repetitions,
        results.scenario.warmup_seconds,
        results.scenario.measure_seconds,
        results.scenario.replay_seconds,
        results.scenario.seed
    );
    let _ = writeln!(out, "\nEquipo:\n\n```json\n{:#}\n```", results.inventory);
    let _ = writeln!(out, "\nMotores: {:?}", results.engines);
    let loads: BTreeSet<&str> = results.trials.iter().map(|t| t.load.as_str()).collect();
    for load in loads {
        let trials: Vec<&Trial> = results.trials.iter().filter(|t| t.load == load).collect();
        let iterations = results.calibrations.get(load).copied().unwrap_or(0);
        let _ = writeln!(
            out,
            "\n## Carga `{load}` ({iterations} iteraciones por píxel)"
        );
        encoders(&mut out, &trials);
        // C → D too: a change must not cost the game more than the version
        // before it.
        let on_the_game = [
            (Condition::A, Condition::B),
            (Condition::A, Condition::D),
            (Condition::C, Condition::D),
            (Condition::A, Condition::E),
            (Condition::D, Condition::E),
            // Stage by stage (ADR-044).
            (Condition::A, Condition::Acquire),
            (Condition::Acquire, Condition::Retain),
            (Condition::Retain, Condition::Convert),
            (Condition::Convert, Condition::D),
            (Condition::A, Condition::Prepared),
            (Condition::Prepared, Condition::Still),
            (Condition::Still, Condition::D),
            // Fewer or more deliveries (ADR-044).
            (Condition::D, Condition::Wide),
            (Condition::D, Condition::Dense),
            (Condition::D, Condition::Mid),
            // Another GPU (ADR-045).
            (Condition::D, Condition::HighAll),
            (Condition::D, Condition::Split),
            (Condition::HighAll, Condition::Split),
        ];
        let recorders = [(Condition::C, Condition::D), (Condition::D, Condition::E)];
        let _ = writeln!(out, "\n### Efecto en la carga\n");
        table(&mut out, results, &trials, &WORKLOAD, &on_the_game);
        let _ = writeln!(out, "\n### Recursos del motor\n");
        table(&mut out, results, &trials, &ENGINE, &recorders);
        let _ = writeln!(out, "\n### Captura y clips\n");
        table(&mut out, results, &trials, &CAPTURE, &recorders);
        gpu_table(&mut out, &trials);
        for condition in Condition::ALL {
            let played: Vec<&[PhaseResult]> = trials
                .iter()
                .filter(|t| t.condition == condition)
                .map(|t| t.phases.as_slice())
                .collect();
            phases::table(&mut out, condition.label(), &played);
        }
        problems(&mut out, &trials);
    }
    let _ = writeln!(
        out,
        "\n---\nMediana entre repeticiones (CV = desviación/media). Diferencias pareadas por repetición con intervalo bootstrap del 95 %; \"claro\" si excluye 0 con 3 pares o más. El frame time es el intervalo entre `Present`, no el de pantalla (para la pantalla, tools/compare/presentmon.py con una traza). 1% low = 1000 / media del 1 % de cuadros más lentos. La CPU del motor es tiempo de CPU del proceso / ventana."
    );
    out
}
