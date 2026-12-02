//! Noticing that the recording falls behind (ADR-054). Pure: no clock of its
//! own, nothing read.
//!
//! The engine does not move a recording to the other GPU because it goes
//! badly: what that costs the game was measured (a game at 170 fps lost 37 to
//! 47 % of its frames when recorded from the other GPU, and none from its own),
//! and the cost cannot be measured while playing. It says so instead, and the
//! person decides what to give up.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::pipeline::StatsSnapshot;

/// Slots without any picture per second above which a recording falls behind
/// (5 % of 60 fps). Slots that repeat the last picture are no failure: a still
/// screen is not one.
const BEHIND: f64 = 3.0;
/// Below this it is well again.
const WELL: f64 = 1.0;
/// Looks that make a rate: the last ten seconds.
const WINDOW: usize = 5;
/// How long it must fall behind before it is said.
pub const SAYS_AFTER: Duration = Duration::from_secs(20);

/// The notice about a recording that falls behind.
#[derive(Debug, Default)]
pub struct Behind {
    last: Option<(Instant, StatsSnapshot)>,
    rates: VecDeque<f64>,
    since: Option<Instant>,
    said: bool,
}

impl Behind {
    fn forget(&mut self) {
        self.last = None;
        self.rates.clear();
        self.since = None;
    }

    /// One look. `Some(on)` when the notice changes; `None` when it stays.
    pub fn step(
        &mut self,
        now: Instant,
        stats: Option<StatsSnapshot>,
        recording: bool,
    ) -> Option<bool> {
        let Some(stats) = stats.filter(|_| recording) else {
            self.forget();
            return self.said.then(|| {
                self.said = false;
                false
            });
        };
        if let Some((at, before)) = self.last {
            let secs = now.duration_since(at).as_secs_f64();
            if stats.skipped_slots < before.skipped_slots
                || stats.frames_encoded < before.frames_encoded
            {
                // A new pipeline counts from zero again.
                self.rates.clear();
                self.since = None;
            } else if secs >= 1.0 {
                self.rates
                    .push_back((stats.skipped_slots - before.skipped_slots) as f64 / secs);
                if self.rates.len() > WINDOW {
                    self.rates.pop_front();
                }
            } else {
                return None;
            }
        }
        self.last = Some((now, stats));
        if self.rates.len() < WINDOW {
            return None;
        }
        let rate = self.rates.iter().sum::<f64>() / self.rates.len() as f64;
        if rate >= BEHIND {
            let since = *self.since.get_or_insert(now);
            if !self.said && now.duration_since(since) >= SAYS_AFTER {
                self.said = true;
                return Some(true);
            }
        } else {
            self.since = None;
            if self.said && rate < WELL {
                self.said = false;
                return Some(false);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests;
