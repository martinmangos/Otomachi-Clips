//! Which GPU each process is using, from the Windows performance counters (the
//! source of Task Manager's GPU graphs; no administrator rights, nothing read
//! from or put into the other processes).

use std::collections::HashMap;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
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
    /// Adapter LUID, low part, as `0x0000f281`.
    pub adapter: String,
    pub engine: u32,
    /// `3D`, `Copy`, `VideoEncode`...
    pub kind: String,
    pub percent: f64,
}

/// `pid_1234_luid_0x00000000_0x0000F281_phys_0_eng_3_engtype_VideoEncode`.
#[must_use]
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

/// An open query on every GPU engine of every process.
pub struct GpuCounters {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

// SAFETY: a PDH query may be used from any thread, one at a time, which `&mut`
// and ownership guarantee.
unsafe impl Send for GpuCounters {}

fn check(status: u32, what: &str) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("{what}: PDH {status:#010x}"))
    }
}

impl GpuCounters {
    /// # Errors
    /// When Windows has no GPU engine counters to offer.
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
        let counters = Self { query, counter };
        check(added, "add counter")?;
        // The first collection only primes the rate counters.
        // SAFETY: valid query.
        let _ = unsafe { PdhCollectQueryData(query) };
        Ok(counters)
    }

    /// Utilisation since the previous call; empty when Windows gives none.
    #[must_use]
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

/// The executable name of every running process. Taken from a snapshot of the
/// process list, which names processes that cannot be opened too.
#[must_use]
pub fn process_names() -> HashMap<u32, String> {
    let mut names = HashMap::new();
    // SAFETY: a snapshot of the process list has no preconditions.
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return names;
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: `entry` has its size set and outlives both calls.
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok();
    while more {
        let end = entry.szExeFile.iter().position(|&c| c == 0);
        let name = &entry.szExeFile[..end.unwrap_or(entry.szExeFile.len())];
        names.insert(entry.th32ProcessID, String::from_utf16_lossy(name));
        // SAFETY: same snapshot and entry.
        more = unsafe { Process32NextW(snapshot, &mut entry) }.is_ok();
    }
    // SAFETY: the snapshot opened above, closed once.
    let _ = unsafe { CloseHandle(snapshot) };
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instance_name_gives_the_process_the_adapter_and_the_engine() {
        let name = "pid_42_luid_0x00000000_0x0000F281_phys_0_eng_3_engtype_VideoEncode";
        let sample = parse_instance(name, 12.5).unwrap();
        assert_eq!((sample.pid, sample.engine), (42, 3));
        assert_eq!(sample.adapter, "0x0000f281");
        assert_eq!(sample.kind, "VideoEncode");
        assert_eq!(parse_instance("_Total", 1.0), None);
    }

    #[test]
    fn the_process_list_has_this_process() {
        let own = std::process::id();
        assert!(process_names()[&own].to_lowercase().ends_with(".exe"));
    }
}
