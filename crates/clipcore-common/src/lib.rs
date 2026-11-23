//! # clipcore-common
//!
//! Shared types, errors, and configuration models used across all ClipCore crates.

pub mod capture;
pub mod config;
pub mod encoder;
pub mod error;
pub mod state;

#[cfg(test)]
mod tests;

pub use capture::*;
pub use config::*;
pub use encoder::*;
pub use error::*;
pub use state::*;
