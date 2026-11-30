//! `otomachi-bench`: reproducible capture benchmarks (ADR-035).
// Win32 process, job object, PDH and DXGI calls are only reachable through
// FFI; every `unsafe` block carries a `// SAFETY:` justification.
#![cfg_attr(
    windows,
    allow(unsafe_code, reason = "Win32 measurement APIs are FFI only")
)]

#[cfg(windows)]
mod cli;
#[cfg(windows)]
mod clip;
#[cfg(windows)]
mod counters;
#[cfg(windows)]
mod cursor;
#[cfg(windows)]
mod engine;
#[cfg(windows)]
mod external;
#[cfg(windows)]
mod hazard;
#[cfg(windows)]
mod inventory;
#[cfg(windows)]
mod phases;
#[cfg(windows)]
mod probe;
#[cfg(windows)]
mod probe_cli;
#[cfg(windows)]
mod probe_report;
#[cfg(windows)]
mod process;
#[cfg(windows)]
mod report;
#[cfg(windows)]
mod scenario;
#[cfg(windows)]
mod soak;
#[cfg(windows)]
mod stages;
#[cfg(windows)]
mod stats;
#[cfg(windows)]
mod trial;
#[cfg(windows)]
mod workload;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    cli::main()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("otomachi-bench needs Windows");
}
