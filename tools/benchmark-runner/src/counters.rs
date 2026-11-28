//! GPU engine utilisation from the Windows performance counters (the source of
//! Task Manager's GPU graphs; no administrator rights needed).

use std::collections::BTreeMap;

use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW,
};
use windows::core::{PCWSTR, w};

/// One instance of the counter: a process on one engine of one adapter.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub pid: u32,
    /// Adapter LUID, low part, in hex.
    pub adapter: String,
    pub engine: u32,
    pub kind: String,
    pub percent: f64,
}

/// `pid_1234_luid_0x00000000_0x0000F281_phys_0_eng_3_engtype_VideoEncode`.
pub fn parse_instance(name: &str, percent: f64) -> Option<Sample> {
    let rest = name.strip_prefix("pid_")?;
    let (pid, rest) = rest.split_once("_luid_")?;
    let (luid, rest) = rest.split_once("_phys_")?;
    let (_, rest) = rest.split_once("_eng_")?;
    let (engine, kind) = rest.split_once("_engtype_")?;
    Some(Sample {
        pid: pid.parse().ok()?,
        adapter: luid.rsplit('_').next()?.to_ascii_lowercase(),
        engine: engine.parse().ok()?,
        kind: kind.to_string(),
        percent,
    })
}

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

pub struct GpuCounters {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

fn check(status: u32, what: &str) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("{what}: PDH {status:#010x}"))
    }
}

impl GpuCounters {
    pub fn new() -> Result<Self, String> {
        let mut query = PDH_HQUERY::default();
        // SAFETY: valid out-pointer; live data source.
        let opened = unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) };
        check(opened, "open")?;
        let mut counter = PDH_HCOUNTER::default();
        // SAFETY: valid query and counter path.
        let added = unsafe {
            PdhAddEnglishCounterW(
                query,
                w!("\\GPU Engine(*)\\Utilization Percentage"),
                0,
                &mut counter,
            )
        };
        check(added, "add counter")?;
        let counters = Self { query, counter };
        // The first collection only primes the rate counters.
        // SAFETY: valid query.
        let _ = unsafe { PdhCollectQueryData(query) };
        Ok(counters)
    }

    /// Utilisation since the previous call.
    pub fn collect(&self) -> Vec<Sample> {
        // SAFETY: valid query.
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return Vec::new();
        }
        let (mut bytes, mut items) = (0u32, 0u32);
        // SAFETY: a size query: no buffer, valid out-pointers.
        let sized = unsafe {
            PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut items, None)
        };
        if sized != PDH_MORE_DATA || bytes == 0 {
            return Vec::new();
        }
        // 8-byte aligned storage for the items and the names after them.
        let mut buffer = vec![0u64; (bytes as usize).div_ceil(8)];
        let pointer = buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        // SAFETY: `buffer` has at least `bytes` bytes.
        let read = unsafe {
            PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut bytes,
                &mut items,
                Some(pointer),
            )
        };
        if read != 0 {
            return Vec::new();
        }
        // SAFETY: the call wrote `items` structures at the start of the buffer.
        let array = unsafe { std::slice::from_raw_parts(pointer, items as usize) };
        array.iter().filter_map(sample_of).collect()
    }
}

fn sample_of(item: &PDH_FMT_COUNTERVALUE_ITEM_W) -> Option<Sample> {
    // SAFETY: the name is NUL-terminated inside the buffer filled by PDH.
    let name = unsafe { item.szName.to_string() }.ok()?;
    // SAFETY: the double member is the one requested with PDH_FMT_DOUBLE.
    let value = unsafe { item.FmtValue.Anonymous.doubleValue };
    parse_instance(&name, value)
}

impl Drop for GpuCounters {
    fn drop(&mut self) {
        // SAFETY: the query opened in `new`, closed once.
        let _ = unsafe { PdhCloseQuery(self.query) };
    }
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
