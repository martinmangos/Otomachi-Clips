//! The machine a run happened on. What cannot be read is said, never guessed.

use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{
    GetLogicalProcessorInformationEx, GlobalMemoryStatusEx, MEMORYSTATUSEX, RelationProcessorCore,
    SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

use otomachi_capture_win::{display_refresh_hz, enumerate_monitors, monitor_models};
use otomachi_encoder_win::{list_adapters, windows_build};

/// The first line a command prints, if it runs.
fn first_line(program: &str, args: &[&str], folder: &Path) -> Option<String> {
    let output = Command::new(program)
        .args(args)
        .current_dir(folder)
        .output()
        .ok()?;
    output.status.success().then(|| {
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .lines()
            .next()
            .unwrap_or_default()
            .to_string()
    })
}

/// The CPU's brand string from `CPUID`.
fn cpu_name() -> String {
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::__cpuid;
        // Leaves 0x8000_0002..=4 hold the 48-byte brand string.
        let bytes: Vec<u8> = (0x8000_0002u32..=0x8000_0004)
            .flat_map(|leaf| {
                let r = __cpuid(leaf);
                [r.eax, r.ebx, r.ecx, r.edx]
            })
            .flat_map(u32::to_le_bytes)
            .collect();
        String::from_utf8_lossy(&bytes)
            .trim_matches(['\0', ' '])
            .to_string()
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        "unknown (not x86-64)".into()
    }
}

fn physical_cores() -> Option<usize> {
    let mut size = 0u32;
    // SAFETY: size query with no buffer.
    let _ = unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut size) };
    let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
    let pointer = buffer
        .as_mut_ptr()
        .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
    // SAFETY: the buffer holds `size` bytes.
    unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, Some(pointer), &mut size) }
        .ok()?;
    let (mut offset, mut cores) = (0usize, 0usize);
    while offset < size as usize {
        // SAFETY: `offset` stays inside the `size` bytes written.
        let record = unsafe { pointer.byte_add(offset) };
        // SAFETY: a record starts there, with its own length.
        let length = unsafe { (*record).Size };
        offset += length as usize;
        cores += 1;
    }
    Some(cores)
}

fn memory() -> Value {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status` has its length set.
    if unsafe { GlobalMemoryStatusEx(&mut status) }.is_err() {
        return Value::Null;
    }
    let gib = |bytes: u64| (bytes as f64 / f64::from(1u32 << 30) * 10.0).round() / 10.0;
    json!({ "total_gib": gib(status.ullTotalPhys), "available_gib": gib(status.ullAvailPhys) })
}

fn power() -> Value {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: valid out-pointer.
    if unsafe { GetSystemPowerStatus(&mut status) }.is_err() {
        return Value::Null;
    }
    json!({
        "on_ac": status.ACLineStatus == 1,
        "battery_percent": (status.BatteryLifePercent <= 100).then_some(status.BatteryLifePercent),
        "scheme": first_line("powercfg", &["/getactivescheme"], Path::new(".")),
    })
}

/// Seconds since the last keyboard or mouse input.
pub fn idle_seconds() -> Option<u64> {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `info` has its size set.
    if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
        return None;
    }
    // SAFETY: no arguments.
    let now = unsafe { windows::Win32::System::SystemInformation::GetTickCount() };
    Some(u64::from(now.wrapping_sub(info.dwTime)) / 1000)
}

/// Which GPU each screen hangs from, as DXGI reports it to this process:
/// `(adapter LUID, screen device name)`.
fn outputs() -> Vec<(u32, String)> {
    // SAFETY: creating a factory has no preconditions.
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    // SAFETY: an out-of-range index returns an error, which ends each loop.
    let adapters = (0..).map_while(|i| unsafe { factory.EnumAdapters1(i) }.ok());
    for adapter in adapters {
        // SAFETY: plain query on a valid adapter.
        let Ok(luid) = (unsafe { adapter.GetDesc1() }).map(|d| d.AdapterLuid.LowPart) else {
            continue;
        };
        // SAFETY: as for the adapters.
        for output in (0..).map_while(|i| unsafe { adapter.EnumOutputs(i) }.ok()) {
            // SAFETY: plain query on a valid output.
            if let Ok(desc) = unsafe { output.GetDesc() } {
                let end = desc.DeviceName.iter().position(|c| *c == 0).unwrap_or(0);
                found.push((luid, String::from_utf16_lossy(&desc.DeviceName[..end])));
            }
        }
    }
    found
}

fn displays() -> Value {
    let outputs = outputs();
    let monitors = enumerate_monitors().unwrap_or_default();
    let models = monitor_models();
    json!({
        "monitors": monitors.iter().map(|m| {
            let screen = models.iter().find(|s| s.device == m.name);
            let adapter = outputs
                .iter()
                .find(|(_, device)| *device == m.name)
                .map(|(luid, _)| format!("{luid:08x}"));
            json!({ "width": m.width, "height": m.height, "primary": m.primary,
                    "adapter_luid": adapter,
                    "model": screen.map(|s| s.model.clone()),
                    "internal": screen.map(|s| s.internal) })
        }).collect::<Vec<_>>(),
        "primary_refresh_hz": display_refresh_hz(),
        "hdr": "not detected",
        "vrr": "not detected",
    })
}

/// Everything recorded with every run.
pub fn collect(repository: &Path) -> Value {
    let adapters: Vec<Value> = list_adapters()
        .unwrap_or_default()
        .iter()
        .map(|a| {
            json!({ "name": a.name, "vendor": format!("{:04X}", a.vendor_id),
                    "device": format!("{:04X}", a.device_id), "driver": a.driver,
                    "luid": format!("{:08x}", a.luid.low) })
        })
        .collect();
    json!({
        "windows": windows_build(),
        "cpu": { "name": cpu_name(), "physical_cores": physical_cores(),
                 "logical": std::thread::available_parallelism().map(std::num::NonZeroUsize::get).ok() },
        "memory": memory(),
        "adapters": adapters,
        "displays": displays(),
        "power": power(),
        "temperatures": "not measured (needs vendor sensors)",
        "frequencies": "not measured",
        "git": {
            "commit": first_line("git", &["rev-parse", "HEAD"], repository),
            "branch": first_line("git", &["branch", "--show-current"], repository),
            "dirty": first_line("git", &["status", "--porcelain", "--untracked-files=no"], repository)
                .is_some_and(|s| !s.is_empty()),
        },
        "rustc": first_line("rustc", &["--version"], repository),
        "idle_seconds_at_start": idle_seconds(),
    })
}
