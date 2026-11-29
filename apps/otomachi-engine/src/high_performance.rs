//! Benchmark-only (ADR-045): the exports a hybrid laptop's driver reads to run
//! a process on the high-performance GPU, which NVIDIA's encoder MFTs need to
//! activate (ADR-031). `build.rs` exports both.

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
