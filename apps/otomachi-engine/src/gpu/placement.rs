//! Trying the other GPU when the recording goes badly, and keeping the one that
//! measures better (ADR-054). Pure: no clock of its own, nothing read.
//!
//! What a GPU costs a recording depends on the PC, the game and the heat, and
//! nothing documents it: so the engine does not guess it. It records where the
//! picture is drawn ([`super::decide`]); if that goes badly it tries the other
//! one for a short time, keeps what works, and remembers what did not.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::Role;
use crate::pipeline::StatsSnapshot;

/// Slots without any picture per second above which a recording goes badly
/// (5 % of 60 fps). Slots that repeat the last picture are not bad: a still
/// screen is not a failure.
const BAD_SKIPPED: f64 = 3.0;
/// Looks that make a rate: the last ten seconds.
const WINDOW: usize = 5;
/// How long it must go badly before the other GPU is tried.
pub const BAD_FOR: Duration = Duration::from_secs(15);
/// After a change the encoder starts again: those seconds say nothing.
const SETTLE: Duration = Duration::from_secs(6);
/// How long the other GPU is measured.
const TRIAL: Duration = Duration::from_secs(20);
/// A trial that has not enough counters by then is given up.
const GIVE_UP: Duration = Duration::from_secs(60);
/// What a trial that did not help rules out for a while.
pub const REJECT_FOR: Duration = Duration::from_secs(30 * 60);
/// The least time between two trials: each one empties the replay memory.
const COOLDOWN: Duration = Duration::from_secs(3 * 60);
/// A GPU that won a trial is kept this long, whatever the picture's drawing
/// says: it was measured, which the drawing is not.
const PIN: Duration = Duration::from_secs(10 * 60);
/// The other GPU is kept when it skips at most this share of what the first did...
const BETTER_THAN: f64 = 0.5;
/// ... or when it skips almost nothing.
const HEALTHY: f64 = 1.0;

/// What to do now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    /// Record on this GPU, to see whether it does better.
    Try(Role),
    /// It did not: back to this one.
    Revert(Role),
}

#[derive(Debug)]
enum State {
    Steady,
    Trial {
        from: Role,
        since: Instant,
        /// Skipped slots per second on `from`, as it was going badly.
        before: f64,
    },
}

/// The memory of the trials.
#[derive(Debug)]
pub struct Placement {
    state: State,
    last: Option<(Instant, StatsSnapshot)>,
    rates: VecDeque<f64>,
    bad_since: Option<Instant>,
    /// `[power saving, high performance]`: until when a GPU is not tried again.
    rejected: [Option<Instant>; 2],
    last_trial: Option<Instant>,
    pinned_until: Option<Instant>,
}

const fn index(role: Role) -> usize {
    match role {
        Role::PowerSaving => 0,
        Role::HighPerformance => 1,
    }
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            state: State::Steady,
            last: None,
            rates: VecDeque::new(),
            bad_since: None,
            rejected: [None, None],
            last_trial: None,
            pinned_until: None,
        }
    }
}

impl Placement {
    /// A new source or the recording off: what was measured says nothing now.
    pub fn reset(&mut self) {
        self.state = State::Steady;
        self.forget_rates();
        self.bad_since = None;
    }

    /// A new source: the pin and what was ruled out belonged to the old one.
    pub fn new_source(&mut self) {
        self.reset();
        self.pinned_until = None;
        self.rejected = [None, None];
    }

    /// A trial is going on.
    #[must_use]
    pub const fn trying(&self) -> bool {
        matches!(self.state, State::Trial { .. })
    }

    /// A GPU that was measured and kept: what the drawing says does not move it.
    #[must_use]
    pub fn pinned(&self, now: Instant) -> bool {
        self.pinned_until.is_some_and(|until| now < until)
    }

    /// A GPU a trial found no better, for a while.
    #[must_use]
    pub fn rejects(&self, now: Instant, role: Role) -> bool {
        self.rejected[index(role)].is_some_and(|until| now < until)
    }

    fn forget_rates(&mut self) {
        self.last = None;
        self.rates.clear();
    }

    /// Takes one look's counters into the recent rate of skipped slots.
    fn take(&mut self, now: Instant, stats: Option<StatsSnapshot>) {
        let Some(stats) = stats else {
            self.forget_rates();
            return;
        };
        if let Some((at, before)) = self.last {
            let secs = now.duration_since(at).as_secs_f64();
            // A new pipeline counts from zero again.
            if stats.skipped_slots < before.skipped_slots
                || stats.frames_encoded < before.frames_encoded
            {
                self.rates.clear();
            } else if secs >= 1.0 {
                let skipped = (stats.skipped_slots - before.skipped_slots) as f64 / secs;
                self.rates.push_back(skipped);
                if self.rates.len() > WINDOW {
                    self.rates.pop_front();
                }
            } else {
                return;
            }
        }
        self.last = Some((now, stats));
    }

    fn mean(&self) -> Option<f64> {
        (self.rates.len() >= WINDOW)
            .then(|| self.rates.iter().sum::<f64>() / self.rates.len() as f64)
    }

    fn can_try(&self, now: Instant, other: Role) -> bool {
        !self.rejects(now, other)
            && self
                .last_trial
                .is_none_or(|at| now.duration_since(at) >= COOLDOWN)
    }

    /// One look. `recording`: video is being recorded. `other`: the GPU that
    /// could be tried, if there is one this process can reach.
    pub fn step(
        &mut self,
        now: Instant,
        current: Role,
        stats: Option<StatsSnapshot>,
        recording: bool,
        other: Option<Role>,
    ) -> Option<Move> {
        if !recording {
            self.reset();
            return None;
        }
        self.take(now, stats);
        match self.state {
            State::Steady => self.steady(now, current, other),
            State::Trial {
                from,
                since,
                before,
            } => self.trial(now, current, (from, since, before)),
        }
    }

    fn steady(&mut self, now: Instant, current: Role, other: Option<Role>) -> Option<Move> {
        let bad = self.mean().is_some_and(|rate| rate >= BAD_SKIPPED);
        if !bad {
            self.bad_since = None;
            return None;
        }
        let since = *self.bad_since.get_or_insert(now);
        let other = other.filter(|role| *role != current && self.can_try(now, *role))?;
        if now.duration_since(since) < BAD_FOR {
            return None;
        }
        let before = self.mean().unwrap_or_default();
        self.state = State::Trial {
            from: current,
            since: now,
            before,
        };
        self.last_trial = Some(now);
        self.bad_since = None;
        self.forget_rates();
        Some(Move::Try(other))
    }

    fn trial(
        &mut self,
        now: Instant,
        current: Role,
        (from, since, before): (Role, Instant, f64),
    ) -> Option<Move> {
        let age = now.duration_since(since);
        // The counters of the first seconds after the change are not typical.
        if age < SETTLE + TRIAL {
            if age < SETTLE {
                self.forget_rates();
            }
            return None;
        }
        let Some(after) = self.mean() else {
            if age < GIVE_UP {
                return None;
            }
            return Some(self.give_back(now, current, from));
        };
        if after <= before * BETTER_THAN || after < HEALTHY {
            self.state = State::Steady;
            self.pinned_until = Some(now + PIN);
            self.forget_rates();
            return None;
        }
        Some(self.give_back(now, current, from))
    }

    /// The other GPU did not do better: rule it out for a while and go back.
    fn give_back(&mut self, now: Instant, current: Role, from: Role) -> Move {
        self.rejected[index(current)] = Some(now + REJECT_FOR);
        self.state = State::Steady;
        self.forget_rates();
        self.bad_since = None;
        Move::Revert(from)
    }
}

#[cfg(test)]
mod tests;
