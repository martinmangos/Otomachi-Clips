//! A reproducible mouse cursor: held still or moved on a fixed path for the
//! cursor scenarios (ADR-036). It moves the real cursor and puts it back where
//! it was when done.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pattern {
    /// Stays at the centre.
    Still,
    /// One circle every two seconds.
    Circle,
    /// Across the radius and back four times a second.
    Sweep,
}

impl Pattern {
    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "still" => Ok(Self::Still),
            "circle" => Ok(Self::Circle),
            "sweep" => Ok(Self::Sweep),
            other => Err(format!("unknown cursor pattern {other}")),
        }
    }

    /// Offset from the centre, `seconds` into the run.
    fn offset(self, seconds: f64, radius: f64) -> (f64, f64) {
        match self {
            Self::Still => (0.0, 0.0),
            Self::Circle => {
                let angle = seconds * std::f64::consts::PI;
                (radius * angle.cos(), radius * angle.sin())
            }
            Self::Sweep => {
                // A triangle wave from -1 to 1 and back, four times a second.
                let phase = (seconds * 4.0).fract();
                (radius * (4.0 * (phase - 0.5).abs() - 1.0), 0.0)
            }
        }
    }
}

/// Restores the cursor when dropped.
struct Restore(POINT);

impl Drop for Restore {
    fn drop(&mut self) {
        // SAFETY: plain call with the position read at the start.
        let _ = unsafe { SetCursorPos(self.0.x, self.0.y) };
    }
}

/// Moves the cursor 125 times a second, as a common mouse reports.
pub fn run(
    pattern: Pattern,
    centre: (i32, i32),
    radius: i32,
    duration: Duration,
) -> Result<(), String> {
    let mut original = POINT::default();
    // SAFETY: valid out-pointer.
    unsafe { GetCursorPos(&mut original) }.map_err(|e| format!("cursor position: {e}"))?;
    let _restore = Restore(original);
    let started = Instant::now();
    let step = Duration::from_millis(8);
    let mut next = started;
    while started.elapsed() < duration {
        let (dx, dy) = pattern.offset(started.elapsed().as_secs_f64(), f64::from(radius));
        // SAFETY: plain call; Windows clamps to the desktop.
        unsafe { SetCursorPos(centre.0 + dx.round() as i32, centre.1 + dy.round() as i32) }
            .map_err(|e| format!("move cursor: {e}"))?;
        next += step;
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        if pattern == Pattern::Still {
            // One placement is enough; leave the cursor alone afterwards.
            std::thread::sleep(duration.saturating_sub(started.elapsed()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_within_the_radius_and_repeat() {
        for pattern in [Pattern::Still, Pattern::Circle, Pattern::Sweep] {
            for k in 0..500 {
                let (x, y) = pattern.offset(f64::from(k) * 0.008, 100.0);
                assert!(x.hypot(y) <= 100.001, "{pattern:?} {x} {y}");
            }
        }
        let (a, b) = (
            Pattern::Circle.offset(0.5, 10.0),
            Pattern::Circle.offset(2.5, 10.0),
        );
        assert!((a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9);
        assert!((Pattern::Sweep.offset(0.0, 10.0).0 - 10.0).abs() < 1e-9);
        assert!((Pattern::Sweep.offset(0.125, 10.0).0 + 10.0).abs() < 1e-9);
    }
}
