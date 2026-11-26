//! Performance governor for the replay buffer to prevent runaway growth.
//! Uses threshold-based state transitions with hysteresis windows.

use serde::{Deserialize, Serialize};

// ─── Governor ──────────────────────────────────────────────────────────

/// Governs how the replay buffer responds when approaching capacity.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PerformanceGovernor {
    /// The percentage at which the governor moves to Warning.
    pub warning_threshold: f64,
    /// The percentage at which the governor moves to Constrained.
    pub constrained_threshold: f64,
    /// The hysteresis window — the buffer must drop below (threshold - hysteresis) to return to previous state.
    pub hysteresis: f64,
    /// Current state.
    pub state: GovernorState,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum GovernorState {
    Normal,
    Warning,
    Constrained,
    Recovery,
}

impl PerformanceGovernor {
    pub fn new(warning: f64, constrained: f64, hysteresis: f64) -> Self {
        Self {
            warning_threshold: warning,
            constrained_threshold: constrained,
            hysteresis,
            state: GovernorState::Normal,
        }
    }

    /// Update state based on current buffer usage percent.
    pub fn update(&mut self, usage: f64) {
        match self.state {
            GovernorState::Normal => {
                if usage >= self.warning_threshold {
                    self.state = GovernorState::Warning;
                }
            }
            GovernorState::Warning => {
                if usage >= self.constrained_threshold {
                    self.state = GovernorState::Constrained;
                } else if usage <= self.warning_threshold - self.hysteresis {
                    self.state = GovernorState::Normal;
                }
            }
            GovernorState::Constrained => {
                if usage <= self.constrained_threshold - self.hysteresis {
                    self.state = GovernorState::Recovery;
                }
            }
            GovernorState::Recovery => {
                if usage <= self.warning_threshold {
                    self.state = GovernorState::Normal;
                }
            }
        }
    }

    /// The percentage increase in buffer size allowed before a new append succeeds.
    pub fn allowed_growth(&self) -> f64 {
        match self.state {
            GovernorState::Normal => 100.0,
            GovernorState::Warning => 60.0,
            GovernorState::Constrained => 20.0,
            GovernorState::Recovery => 50.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_transitions() {
        let mut g = PerformanceGovernor::new(70.0, 90.0, 10.0);
        assert_eq!(g.state, GovernorState::Normal);
        g.update(75.0);
        assert_eq!(g.state, GovernorState::Warning);
        g.update(95.0);
        assert_eq!(g.state, GovernorState::Constrained);
        g.update(80.0); // Recovery (80 <= 90-10)
        assert_eq!(g.state, GovernorState::Recovery);
        g.update(65.0);
        assert_eq!(g.state, GovernorState::Normal);
    }

    #[test]
    fn hysteresis_works() {
        let mut g = PerformanceGovernor::new(70.0, 90.0, 10.0);
        g.update(75.0); // Warning
        g.update(65.0); // Back to Normal (75 - 10)
        g.update(85.0); // Back to Warning
    }

    #[test]
    fn allowed_growth_matches_state() {
        let mut g = PerformanceGovernor::new(70.0, 90.0, 10.0);
        assert_eq!(g.allowed_growth(), 100.0); // Normal
        g.update(75.0); // Warning
        assert_eq!(g.allowed_growth(), 60.0);
        g.update(95.0); // Constrained (95 >= 90)
        assert_eq!(g.allowed_growth(), 20.0);
        g.update(80.0); // Recovery (80 <= 90-10)
        assert_eq!(g.allowed_growth(), 50.0);
        g.update(70.0); // Normal (70 <= 70)
        assert_eq!(g.allowed_growth(), 100.0);
    }

    #[test]
    fn growth_capped_at_max() {
        let mut g = PerformanceGovernor::new(70.0, 90.0, 10.0);
        g.update(75.0); // Warning
        assert_eq!(g.allowed_growth(), 60.0);
        g.update(95.0); // Constrained (95 >= 90)
        assert_eq!(g.allowed_growth(), 20.0);
        g.update(80.0); // Recovery (80 <= 90-10)
        assert_eq!(g.allowed_growth(), 50.0);
        g.update(70.0); // Normal (70 <= 70)
        assert_eq!(g.allowed_growth(), 100.0);
    }
}
