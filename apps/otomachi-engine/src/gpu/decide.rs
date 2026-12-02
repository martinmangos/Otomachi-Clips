//! When to change the recording GPU. Pure: no clock of its own, nothing read.
//!
//! Changing it restarts the recorder, which empties the replay memory. So the
//! way up is quick (a game is starting and the memory holds what came before
//! it), and the way back waits until the memory no longer holds anything of the
//! game, so that a play can still be saved after closing it.

use std::time::{Duration, Instant};

use otomachi_common::GpuPreference;

use super::Role;

/// A program's 3D use, in percent of one GPU, that shows it draws there.
const PROGRAM_ENTER: f64 = 5.0;
/// Once on the high-performance GPU, this much keeps it there (menus, loading).
const PROGRAM_STAY: f64 = 1.0;
/// Recording a screen: what one program must use of the high-performance GPU.
const SCREEN_ENTER: f64 = 10.0;
const SCREEN_STAY: f64 = 3.0;
/// How long the evidence must last before moving up.
pub const UP_HOLD: Duration = Duration::from_secs(6);
/// The shortest wait before going back.
pub const MIN_DOWN_HOLD: Duration = Duration::from_secs(120);
/// Kept after the replay memory has gone past the last use.
const DOWN_MARGIN: Duration = Duration::from_secs(30);
/// After the user chooses another source the memory is empty: nothing to keep.
const FRESH: Duration = Duration::from_secs(20);
/// A high-performance recorder with no video for this long cannot record.
pub const HEALTH_LIMIT: Duration = Duration::from_secs(30);

/// A program's 3D use on each GPU, in percent.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Load {
    pub high_performance: f64,
    pub power_saving: f64,
}

/// What one look at the PC says about what is being recorded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Observation {
    /// Recording one program; `None` while it is not running.
    Program(Option<Load>),
    /// Recording a screen: the most any program uses of the high-performance
    /// GPU, and the GPU that drives the screen when Windows says it.
    Screen {
        busiest_on_high_performance: f64,
        driven_by: Option<Role>,
    },
}

/// The GPU what is recorded calls for. `None`: nothing to go by, stay.
#[must_use]
pub fn wanted(seen: &Observation, current: Role) -> Option<Role> {
    let high = current == Role::HighPerformance;
    match *seen {
        Observation::Program(None) => Some(Role::PowerSaving),
        Observation::Program(Some(load)) => {
            let enough = if high { PROGRAM_STAY } else { PROGRAM_ENTER };
            if load.high_performance >= enough && load.high_performance > load.power_saving {
                Some(Role::HighPerformance)
            } else if load.power_saving >= PROGRAM_ENTER
                && load.power_saving > load.high_performance
            {
                Some(Role::PowerSaving)
            } else {
                None
            }
        }
        // A game on the high-performance GPU, or else wherever the screen is
        // driven: its pictures are there already, and nothing is copied.
        Observation::Screen {
            busiest_on_high_performance,
            driven_by,
        } => {
            let enough = if high { SCREEN_STAY } else { SCREEN_ENTER };
            Some(if busiest_on_high_performance >= enough {
                Role::HighPerformance
            } else {
                driven_by.unwrap_or(Role::PowerSaving)
            })
        }
    }
}

/// What the user's choice alone decides; `None` leaves it to the evidence.
/// `blocked`: the high-performance GPU could not record.
#[must_use]
pub fn forced(preference: GpuPreference, blocked: bool) -> Option<Role> {
    match preference {
        GpuPreference::Auto => None,
        GpuPreference::HighPerformance if !blocked => Some(Role::HighPerformance),
        GpuPreference::HighPerformance | GpuPreference::PowerSaving => Some(Role::PowerSaving),
    }
}

/// Turns what is wanted at each look into a change, once it has lasted.
#[derive(Debug, Default)]
pub struct Switcher {
    wanting: Option<(Role, Instant)>,
    fresh_until: Option<Instant>,
}

impl Switcher {
    /// The user chose something else to record.
    pub fn source_changed(&mut self, now: Instant) {
        self.wanting = None;
        self.fresh_until = Some(now + FRESH);
    }

    /// Forgets the evidence gathered so far.
    pub fn reset(&mut self) {
        self.wanting = None;
    }

    /// The GPU to change to now, if any. `replay` is what the memory holds.
    pub fn step(
        &mut self,
        now: Instant,
        current: Role,
        wanted: Option<Role>,
        replay: Duration,
    ) -> Option<Role> {
        let Some(target) = wanted.filter(|role| *role != current) else {
            self.wanting = None;
            return None;
        };
        let since = match self.wanting {
            Some((role, since)) if role == target => since,
            _ => {
                self.wanting = Some((target, now));
                now
            }
        };
        let fresh = self.fresh_until.is_some_and(|until| now < until);
        let hold = if target == Role::HighPerformance || fresh {
            UP_HOLD
        } else {
            MIN_DOWN_HOLD.max(replay + DOWN_MARGIN)
        };
        (now.duration_since(since) >= hold).then_some(target)
    }
}

/// Notices a recorder that should be producing video and is not.
#[derive(Debug, Default)]
pub struct Health {
    silent_since: Option<Instant>,
}

impl Health {
    /// True once video has been expected and missing for [`HEALTH_LIMIT`].
    pub fn failed(&mut self, now: Instant, expects_video: bool, has_video: bool) -> bool {
        if !expects_video || has_video {
            self.silent_since = None;
            return false;
        }
        let since = *self.silent_since.get_or_insert(now);
        now.duration_since(since) >= HEALTH_LIMIT
    }
}

#[cfg(test)]
mod tests;
