//! What a soak shows: whether resources grow, whether saving or recording gets
//! worse over time, and when the recording stalled.

use std::fmt::Write;

use super::{Sample, Save, Soak};
use crate::stages::Interval;

/// A stage this long in one interval is a stall (ADR-036 saw 100 to 170 ms).
const STALL_MS: f64 = 100.0;
/// The engine's start is left out of trends: up to this many seconds.
const SETTLING_S: f64 = 120.0;
const LISTED_STALLS: usize = 30;
/// A slope from a shorter run would be noise read as growth.
const SLOPE_FROM_S: f64 = 900.0;

/// A resource over the run.
#[derive(Debug, Default, PartialEq)]
pub struct Trend {
    /// Medians of the first and last tenth of the settled samples.
    pub first: f64,
    pub last: f64,
    pub max: f64,
    /// Least-squares slope over the settled samples.
    pub per_hour: f64,
}

pub fn median(mut values: Vec<f64>) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    if values.len() % 2 == 1 {
        values[middle]
    } else {
        f64::midpoint(values[middle - 1], values[middle])
    }
}

/// Samples after the start: two minutes, or a tenth of a short run.
fn settled(samples: &[Sample]) -> &[Sample] {
    let end = samples.last().map_or(0.0, |s| s.at_s);
    let from = SETTLING_S.min(end / 10.0);
    let start = samples.iter().position(|s| s.at_s >= from).unwrap_or(0);
    &samples[start..]
}

pub fn trend(samples: &[Sample], value: impl Fn(&Sample) -> f64) -> Trend {
    let max = samples.iter().map(&value).fold(0.0, f64::max);
    let samples = settled(samples);
    if samples.is_empty() {
        return Trend::default();
    }
    let tenth = samples.len().div_ceil(10);
    let part = |part: &[Sample]| median(part.iter().map(&value).collect());
    let count = samples.len() as f64;
    let mean_t = samples.iter().map(|s| s.at_s).sum::<f64>() / count;
    let mean_v = samples.iter().map(&value).sum::<f64>() / count;
    let (mut above, mut below) = (0.0, 0.0);
    for sample in samples {
        let t = sample.at_s - mean_t;
        above += t * (value(sample) - mean_v);
        below += t * t;
    }
    Trend {
        first: part(&samples[..tenth]),
        last: part(&samples[samples.len() - tenth..]),
        max,
        per_hour: if below > 0.0 {
            above / below * 3600.0
        } else {
            0.0
        },
    }
}

/// An interval that stalled: a long stage, or nothing delivered.
pub fn stalled(interval: &Interval) -> bool {
    interval.worst_ms >= STALL_MS || interval.deliveries == 0
}

fn resources(out: &mut String, soak: &Soak) {
    type Value = fn(&Sample) -> f64;
    let rows: [(&str, Value); 7] = [
        ("Memoria privada (MB)", |s| s.private_mb),
        ("Memoria en uso (MB)", |s| s.working_set_mb),
        ("Handles", |s| f64::from(s.handles)),
        ("Hilos", |s| f64::from(s.threads)),
        ("CPU (% de un núcleo)", |s| s.cpu_percent_of_core),
        ("CPU de todo lo demás (% de un núcleo)", |s| {
            s.other_cpu_percent_of_core
        }),
        ("GPU 3D de todo lo demás (%)", |s| s.other_gpu_3d_percent),
    ];
    out.push_str("## Recursos\n\n");
    out.push_str(
        "| | Al principio | Al final | Máximo | Cambio por hora |\n|---|---|---|---|---|\n",
    );
    for (name, value) in rows {
        let t = trend(&soak.samples, value);
        let slope = if soak.recorded_seconds >= SLOPE_FROM_S {
            format!("{:+.1}", t.per_hour)
        } else {
            "—".to_string()
        };
        let _ = writeln!(
            out,
            "| {name} | {:.1} | {:.1} | {:.1} | {slope} |",
            t.first, t.last, t.max
        );
    }
    out.push_str(
        "\nPrincipio y final: mediana del primer y del último décimo, sin el arranque. \
         El cambio por hora es una recta ajustada y solo se da a partir de 15 minutos.\n",
    );
}

fn saves(out: &mut String, saves: &[Save]) {
    let latency = |part: &[Save]| median(part.iter().map(|s| s.latency_ms).collect());
    let third = saves.len().div_ceil(3);
    let checked: Vec<_> = saves.iter().filter_map(|s| s.clip.as_ref()).collect();
    let failed = checked.iter().filter(|c| !c.failures.is_empty()).count();
    let frames: usize = checked.iter().map(|c| c.sequence.frames).sum();
    let repeated: usize = checked.iter().map(|c| c.sequence.repeated).sum();
    let missed: u64 = checked.iter().map(|c| c.sequence.missed).sum();
    let disorder: usize = checked.iter().map(|c| c.sequence.out_of_order).sum();
    let _ = write!(
        out,
        "\n## Clips\n\n{} guardados, {} validados, {failed} con fallos. De {frames} cuadros: \
         {repeated} repetidos, {missed} de la carga sin grabar, {disorder} fuera de orden.\n",
        saves.len(),
        checked.len()
    );
    if !saves.is_empty() {
        let _ = writeln!(
            out,
            "\nGuardar (ms): primer tercio {:.0}, último tercio {:.0}, máximo {:.0}.",
            latency(&saves[..third]),
            latency(&saves[saves.len() - third..]),
            saves.iter().map(|s| s.latency_ms).fold(0.0, f64::max)
        );
    }
}

/// The most everything else used while the frames of a clip were recorded: the
/// samples of its seconds, and the one that ends after them.
pub fn others_during(samples: &[Sample], saved_at_s: f64, replay_s: f64) -> (f64, f64) {
    let from = saved_at_s - replay_s;
    samples
        .iter()
        .filter(|s| s.at_s > from && s.at_s <= saved_at_s + 5.0)
        .fold((0.0, 0.0), |(cpu, gpu), s| {
            (
                f64::max(cpu, s.other_cpu_percent_of_core),
                f64::max(gpu, s.other_gpu_3d_percent),
            )
        })
}

/// Clips that lost frames of the load, next to what else ran then.
fn losses(out: &mut String, soak: &Soak) {
    let lost: Vec<_> = soak
        .saves
        .iter()
        .filter_map(|s| s.clip.as_ref().map(|c| (s.at_s, &c.sequence)))
        .filter(|(_, sequence)| sequence.missed > 0)
        .collect();
    if lost.is_empty() {
        return;
    }
    let usual = |value: fn(&Sample) -> f64| median(soak.samples.iter().map(value).collect());
    let _ = write!(
        out,
        "\nClips con cuadros sin grabar. Todo lo demás usa normalmente {:.0} % de un núcleo y \
         {:.1} % de la GPU (medianas); las columnas son el máximo mientras se grababa cada clip.\n\n\
         | Guardado en (s) | Sin grabar | Repetidos | CPU de lo demás | GPU 3D de lo demás |\n|---|---|---|---|---|\n",
        usual(|s| s.other_cpu_percent_of_core),
        usual(|s| s.other_gpu_3d_percent)
    );
    for (at, sequence) in lost {
        let (cpu, gpu) = others_during(&soak.samples, at, f64::from(soak.scenario.replay_seconds));
        let _ = writeln!(
            out,
            "| {at:.0} | {} | {} | {cpu:.0} | {gpu:.1} |",
            sequence.missed, sequence.repeated
        );
    }
}

fn recording(out: &mut String, soak: &Soak) {
    let total = |value: fn(&Interval) -> u64| soak.intervals.iter().map(value).sum::<u64>();
    let _ = write!(
        out,
        "\n## Grabación\n\n{} cuadros codificados, {} huecos sin cuadro, {} codificaciones lentas.\n",
        total(|i| i.frames_encoded),
        total(|i| i.skipped_slots),
        total(|i| i.slow_encodes)
    );
    let stalls: Vec<&Interval> = soak.intervals.iter().filter(|i| stalled(i)).collect();
    let _ = writeln!(
        out,
        "\nParones (una etapa de {STALL_MS:.0} ms o más, o un intervalo sin entregas): {} de {} intervalos.",
        stalls.len(),
        soak.intervals.len()
    );
    if stalls.is_empty() {
        return;
    }
    out.push_str(
        "\n| Segundo | Etapa más lenta | ms | Entregas | Desde el guardado anterior (s) |\n|---|---|---|---|---|\n",
    );
    for stall in stalls.iter().take(LISTED_STALLS) {
        let at = stall.unix_ms.saturating_sub(soak.started_unix_ms) as f64 / 1000.0;
        let since = soak
            .saves
            .iter()
            .rev()
            .find(|s| s.at_s <= at)
            .map_or_else(|| "—".to_string(), |s| format!("{:.1}", at - s.at_s));
        let _ = writeln!(
            out,
            "| {at:.0} | {} | {:.0} | {} | {since} |",
            stall.worst_stage, stall.worst_ms, stall.deliveries
        );
    }
}

pub fn markdown(soak: &Soak) -> String {
    let ended = if soak.ended.is_empty() {
        "sin terminar"
    } else {
        &soak.ended
    };
    let mut out = format!(
        "# Prueba de resistencia — {}\n\nPrevisto {:.0} min, grabados {:.1} min. Fin: {ended}. \
         Un clip de {} s cada {} s. Encoder: {}.\n\n",
        soak.scenario.name,
        soak.planned_seconds as f64 / 60.0,
        soak.recorded_seconds / 60.0,
        soak.scenario.replay_seconds,
        soak.save_every_seconds,
        soak.encoder.as_deref().unwrap_or("desconocido")
    );
    resources(&mut out, soak);
    saves(&mut out, &soak.saves);
    losses(&mut out, soak);
    recording(&mut out, soak);
    if let Some(load) = &soak.workload {
        let _ = write!(
            out,
            "\n## Carga\n\n{:.1} fps de media, 1 % low {:.1}, {} tirones.\n",
            load.frames.avg_fps, load.frames.low1_fps, load.frames.stutters
        );
    }
    out.push_str("\n## Errores\n\n");
    if soak.errors.is_empty() {
        out.push_str("Ninguno.\n");
    }
    for error in &soak.errors {
        let _ = writeln!(out, "- {error}");
    }
    out
}

#[cfg(test)]
mod tests;
