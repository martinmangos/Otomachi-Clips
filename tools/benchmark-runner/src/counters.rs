//! GPU engine utilisation: the engine's own reading of it, and how the bench
//! adds it up.

use std::collections::BTreeMap;

#[cfg(test)]
pub use otomachi_capture_win::gpu_load::parse_instance;
pub use otomachi_capture_win::gpu_load::{GpuCounters, Sample};

/// Utilisation per `adapter/engine kind`: the busiest engine of that kind,
/// summing the processes of `filter` (all when `None`).
pub fn by_kind(samples: &[Sample], filter: Option<u32>) -> BTreeMap<String, f64> {
    let mut engines: BTreeMap<(String, String, u32), f64> = BTreeMap::new();
    for s in samples {
        if filter.is_none_or(|pid| pid == s.pid) {
            *engines
                .entry((s.adapter.clone(), s.kind.clone(), s.engine))
                .or_default() += s.percent;
        }
    }
    let mut out: BTreeMap<String, f64> = BTreeMap::new();
    for ((adapter, kind, _), percent) in engines {
        let entry = out.entry(format!("{adapter}/{kind}")).or_default();
        *entry = entry.max(percent);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instances_parse_and_kinds_take_their_busiest_engine() {
        let name = "pid_42_luid_0x00000000_0x0000F281_phys_0_eng_3_engtype_VideoEncode";
        let sample = parse_instance(name, 12.5).unwrap();
        assert_eq!((sample.pid, sample.engine), (42, 3));
        assert_eq!(sample.adapter, "0x0000f281");
        let samples = [
            sample.clone(),
            Sample {
                pid: 7,
                ..sample.clone()
            },
            Sample {
                engine: 4,
                percent: 5.0,
                ..sample
            },
        ];
        assert_eq!(by_kind(&samples, None)["0x0000f281/VideoEncode"], 25.0);
        assert_eq!(by_kind(&samples, Some(7))["0x0000f281/VideoEncode"], 12.5);
        assert_eq!(parse_instance("_Total", 1.0), None);
    }
}
