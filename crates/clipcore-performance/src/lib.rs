//! # clipcore-performance
//!
//! Performance governor for the replay buffer to prevent runaway growth.
//! Uses threshold-based state transitions with hysteresis windows.
//!
//! Note: The primary implementation lives in `clipcore-common` for shared access.
//! This crate provides a thin compatibility wrapper.

pub use clipcore_common::performance::{GovernorState, PerformanceGovernor};
