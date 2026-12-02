//! A graphics adapter, named the way Windows names it for one boot.

use serde::{Deserialize, Serialize};

/// The LUID of a graphics adapter: what picks one among the PC's GPUs. Valid
/// until the next reboot; what a PC can do with it is measured, never assumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AdapterId {
    /// `LUID.HighPart`.
    pub high: i32,
    /// `LUID.LowPart`.
    pub low: u32,
}

impl std::fmt::Display for AdapterId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:08x}:{:08x}", self.high, self.low)
    }
}
