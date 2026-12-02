//! Which GPU records on a PC with two (ADR-053).
//!
//! A program can only use an NVIDIA encoder from a process that runs on that
//! GPU (ADR-031), and which GPU a process runs on is decided when it starts. So
//! there are two builds of the engine, and on a PC with two GPUs a small
//! [`supervisor`] runs the one the recording calls for. The running engine
//! [`watch`]es what is recorded and ends with a code that says which one comes
//! next. A PC with one GPU runs the engine directly, as before.

pub mod decide;
pub mod observe;
pub mod placement;
#[cfg(windows)]
#[allow(unsafe_code, reason = "job objects and a named mutex are Win32 calls")]
pub mod supervisor;
#[cfg(windows)]
pub mod watch;

/// The build that asks the driver for the high-performance GPU.
pub const HIGH_PERFORMANCE_EXE: &str = "otomachi-engine-gpu.exe";

/// What an engine ends with to be followed by the high-performance build.
pub const EXIT_TO_HIGH_PERFORMANCE: u8 = 80;
/// ... by the normal one.
pub const EXIT_TO_POWER_SAVING: u8 = 81;
/// The high-performance build cannot record on this PC: the normal one follows
/// and stays.
pub const EXIT_HIGH_PERFORMANCE_FAILED: u8 = 82;

/// Which of the two an engine was started as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    PowerSaving,
    HighPerformance,
}

impl Role {
    /// The value of `--gpu-role`.
    #[must_use]
    pub const fn as_arg(self) -> &'static str {
        match self {
            Self::PowerSaving => "power-saving",
            Self::HighPerformance => "high-performance",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::PowerSaving, Self::HighPerformance]
            .into_iter()
            .find(|role| role.as_arg() == text)
    }

    /// The code that asks for this role next.
    #[must_use]
    pub const fn exit_code(self) -> u8 {
        match self {
            Self::PowerSaving => EXIT_TO_POWER_SAVING,
            Self::HighPerformance => EXIT_TO_HIGH_PERFORMANCE,
        }
    }
}
