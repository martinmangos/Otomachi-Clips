//! # otomachi-performance
//!
//! Performance governor for the replay buffer to prevent runaway growth.
//! Uses threshold-based state transitions with hysteresis windows.
//!
//! Note: The primary implementation lives in `otomachi-common` for shared access.
//! This crate provides a thin compatibility wrapper.

pub use otomachi_common::performance::{GovernorState, PerformanceGovernor};
