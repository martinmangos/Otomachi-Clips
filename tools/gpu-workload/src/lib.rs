//! The parts of the workload that the benchmark runner also uses: the frame
//! marker drawn on screen, the frame-time statistics and the frame log.

#[cfg(windows)]
pub mod frame_log;
pub mod marker;
pub mod metrics;
pub mod timeline;
