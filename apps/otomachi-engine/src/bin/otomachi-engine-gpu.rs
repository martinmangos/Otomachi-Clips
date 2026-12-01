//! The engine built to run on a hybrid PC's high-performance GPU (ADR-053):
//! the driver reads these two exports when the process starts. NVIDIA's
//! encoders only work from a process running there (ADR-031).

#![allow(unsafe_code, reason = "the exported symbols are `no_mangle`")]

/// [NVIDIA's request](https://developer.download.nvidia.com/devzone/devcenter/gamegraphics/files/OptimusRenderingPolicies.pdf).
#[unsafe(no_mangle)]
#[used]
#[allow(
    non_upper_case_globals,
    reason = "the driver looks for this exact name"
)]
pub static NvOptimusEnablement: u32 = 1;

/// AMD's equivalent request.
#[unsafe(no_mangle)]
#[used]
#[allow(
    non_upper_case_globals,
    reason = "the driver looks for this exact name"
)]
pub static AmdPowerXpressRequestHighPerformance: u32 = 1;

fn main() -> std::process::ExitCode {
    otomachi_engine::app::main()
}
