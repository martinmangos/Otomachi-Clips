//! Engine state machine types and transitions.
//!
//! The engine progresses through distinct states; only valid transitions are allowed.

use serde::{Deserialize, Serialize};

/// Represents the current operational state of the capture engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EngineState {
    /// No capture session is active.
    Stopped,
    /// Resources are being initialized (GPU, encoder, audio).
    Initializing,
    /// Ready to start capturing. Replay buffer empty or cleared.
    Ready,
    /// Actively capturing frames into the replay buffer.
    Capturing,
    /// Reconfiguring capture settings mid-session.
    Reconfiguring,
    /// Saving a replay snapshot (non-blocking for capture).
    Saving,
    /// Recovering from an error (e.g., device lost, access lost).
    Recovering,
    /// Capture could not recover; only a manual SetSource/Reconfigure leaves it.
    Failed,
}

/// Defines which transitions are valid between states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidTransitions;

impl EngineState {
    /// Returns the set of states this state can transition to.
    pub fn next_states(&self) -> &'static [EngineState] {
        match self {
            EngineState::Stopped => &[EngineState::Initializing],
            EngineState::Initializing => &[EngineState::Ready, EngineState::Failed],
            EngineState::Ready => &[
                EngineState::Capturing,
                EngineState::Reconfiguring,
                EngineState::Recovering,
                EngineState::Failed,
            ],
            EngineState::Capturing => &[
                EngineState::Ready,
                EngineState::Reconfiguring,
                EngineState::Saving,
                EngineState::Recovering,
                EngineState::Failed,
            ],
            EngineState::Reconfiguring => &[
                EngineState::Capturing,
                EngineState::Ready,
                EngineState::Recovering,
                EngineState::Failed,
            ],
            EngineState::Saving => &[EngineState::Capturing],
            EngineState::Recovering => &[EngineState::Ready, EngineState::Failed],
            EngineState::Failed => &[EngineState::Ready], // only an explicit restart (SetSource/Reconfigure) leaves it
        }
    }

    /// Attempts a transition, returning Ok if valid.
    pub fn try_transition(&self, target: EngineState) -> Result<(), TransitionError> {
        let allowed = self.next_states();
        if allowed.contains(&target) {
            Ok(())
        } else {
            Err(TransitionError {
                from: *self,
                to: target,
            })
        }
    }

    /// Whether the engine is actively capturing frames.
    pub fn is_capturing(&self) -> bool {
        matches!(self, EngineState::Capturing | EngineState::Saving)
    }

    /// Whether the engine is in a terminal/error state.
    pub fn is_terminal(&self) -> bool {
        matches!(self, EngineState::Failed)
    }

    /// Stable, human-readable name used by the IPC protocol and the UI.
    pub fn as_str(&self) -> &'static str {
        match self {
            EngineState::Stopped => "Stopped",
            EngineState::Initializing => "Initializing",
            EngineState::Ready => "Ready",
            EngineState::Capturing => "Capturing",
            EngineState::Reconfiguring => "Reconfiguring",
            EngineState::Saving => "Saving",
            EngineState::Recovering => "Recovering",
            EngineState::Failed => "Failed",
        }
    }
}

/// Error for invalid state transitions.
#[derive(Debug, thiserror::Error)]
#[error("cannot transition from {from:?} to {to:?}")]
pub struct TransitionError {
    pub from: EngineState,
    pub to: EngineState,
}
