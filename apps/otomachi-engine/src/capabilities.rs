//! What this PC can encode, measured on it (ADR-033).
//!
//! The probe runs in a process of its own ([`child`], [`parent`]), so a driver
//! that crashes takes the probe down and not the recording. Results are kept
//! until the drivers, Windows or the app change ([`store`]).

#[cfg(windows)]
pub mod child;
#[cfg(windows)]
pub mod parent;
pub mod protocol;
pub mod store;
#[cfg(test)]
mod tests;

#[cfg(windows)]
use std::path::Path;

use otomachi_common::Codec;
use serde::{Deserialize, Serialize};

pub use protocol::{CodecRecord, CrashedRoute, RouteKind, StoredRoute};

/// Every codec the engine offers.
pub const CODECS: [Codec; 3] = [Codec::H264, Codec::Hevc, Codec::Av1];

/// The result of probing every codec.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// One entry per probed codec.
    pub codecs: Vec<CodecRecord>,
    /// Routes that closed the probe process: never tried again on these drivers.
    pub crashed: Vec<CrashedRoute>,
}

impl Capabilities {
    /// What was measured for `codec`.
    #[must_use]
    pub fn record(&self, codec: Codec) -> Option<&CodecRecord> {
        self.codecs.iter().find(|r| r.codec == codec.as_str())
    }

    /// What the encoder ladder should know when it opens `codec`.
    #[must_use]
    pub fn routes_for(&self, codec: Codec) -> RoutePlan {
        RoutePlan {
            first: self.record(codec).and_then(|r| r.best.clone()),
            skip: self
                .crashed
                .iter()
                .filter(|c| c.codec == codec.as_str())
                .map(|c| c.route.clone())
                .collect(),
        }
    }
}

/// The stored result for this PC, if it still applies.
#[cfg(windows)]
#[must_use]
pub fn cached(path: &Path) -> Option<Capabilities> {
    store::load(path, &store::current_key().ok()?)
}

/// Probes every codec in a process of its own and stores the result. Blocks for
/// some seconds. `None` when the probe cannot run.
#[cfg(windows)]
#[must_use]
pub fn detect(path: &Path) -> Option<Capabilities> {
    let key = store::current_key()
        .map_err(|error| tracing::warn!(%error, "cannot identify this PC's adapters"))
        .ok()?;
    let executable = std::env::current_exe()
        .map_err(|error| tracing::warn!(%error, "cannot find the engine executable"))
        .ok()?;
    let capabilities = parent::run(&executable)?;
    store::save(path, key, &capabilities);
    Some(capabilities)
}

/// The probe's advice for one codec.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoutePlan {
    /// The route measured as the one to use.
    pub first: Option<StoredRoute>,
    /// Routes that must not be tried.
    pub skip: Vec<StoredRoute>,
}

#[cfg(windows)]
impl RoutePlan {
    /// The plan as the encoder takes it.
    pub(crate) fn preference(&self) -> otomachi_encoder_win::RoutePreference {
        otomachi_encoder_win::RoutePreference {
            first: self.first.as_ref().map(child::to_route_id),
            skip: self.skip.iter().map(child::to_route_id).collect(),
        }
    }
}

/// How much is known about this PC's encoders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum CapabilityState {
    /// There is no probe result and none is coming.
    #[default]
    Unknown,
    /// The probe is running.
    Probing,
    /// Measured.
    Known(Capabilities),
}
