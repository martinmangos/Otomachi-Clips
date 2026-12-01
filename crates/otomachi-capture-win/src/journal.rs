//! What became of every frame Windows handed to the capture, for benchmarks
//! (ADR-049). A picture with no entry never got here. Off by default: the
//! app's own recording keeps nothing.

use windows::Graphics::Capture::Direct3D11CaptureFrame;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

use super::WgcCapture;

/// What the capture did with a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fate {
    /// Handed to the caller.
    Used = 0,
    /// Older than the caller wanted: closed without a copy.
    Surplus = 1,
    /// Changed almost nothing: held back for a slot with no new picture.
    Held = 2,
    /// A held frame the caller took after all.
    Taken = 3,
    /// A held frame closed unused.
    LetGo = 4,
}

impl Fate {
    /// What becomes of a frame as it arrives. A small change is held back
    /// whether or not it is also surplus.
    pub(crate) const fn of(small: bool, surplus: bool) -> Self {
        match (small, surplus) {
            (true, _) => Self::Held,
            (false, true) => Self::Surplus,
            (false, false) => Self::Used,
        }
    }
}

/// `[fate, stamp, noted]`: the frame's `SystemRelativeTime` and when this was
/// written down. Both are the performance counter in 100 ns ticks, so they
/// line up with other processes' timings; -1 when Windows gave no time.
pub type Entry = [i64; 3];

/// The performance counter in 100 ns ticks.
fn now_ticks() -> i64 {
    let (mut count, mut frequency) = (0, 0);
    // Neither call fails on supported Windows.
    // SAFETY: a valid out-pointer.
    let _ = unsafe { QueryPerformanceCounter(&mut count) };
    // SAFETY: a valid out-pointer.
    let _ = unsafe { QueryPerformanceFrequency(&mut frequency) };
    let ticks = i128::from(count) * 10_000_000 / i128::from(frequency.max(1));
    i64::try_from(ticks).unwrap_or(i64::MAX)
}

#[derive(Debug, Default)]
pub(crate) struct Journal {
    entries: Option<Vec<Entry>>,
}

impl Journal {
    /// Keeping nothing.
    pub(crate) const OFF: Self = Self { entries: None };

    pub(crate) fn note(&mut self, fate: Fate, stamp: Option<i64>) {
        if let Some(entries) = self.entries.as_mut() {
            entries.push([fate as i64, stamp.unwrap_or(-1), now_ticks()]);
        }
    }

    /// A held frame is about to be closed unused.
    pub(crate) fn let_go(&mut self, held: &Direct3D11CaptureFrame) {
        if self.entries.is_some() {
            let stamp = held.SystemRelativeTime().ok().map(|t| t.Duration);
            self.note(Fate::LetGo, stamp);
        }
    }

    fn start(&mut self) {
        self.entries.get_or_insert_default();
    }

    fn take(&mut self) -> Vec<Entry> {
        self.entries
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }
}

impl WgcCapture {
    /// From now on, writes down what becomes of every frame. The caller must
    /// drain it with [`Self::take_journal`], or it grows without bound.
    pub fn keep_journal(&mut self) {
        self.journal.start();
    }

    /// The entries since the last call; empty unless one is kept.
    pub fn take_journal(&mut self) -> Vec<Entry> {
        self.journal.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_change_is_held_even_when_surplus() {
        assert_eq!(Fate::of(true, true), Fate::Held);
        assert_eq!(Fate::of(true, false), Fate::Held);
        assert_eq!(Fate::of(false, true), Fate::Surplus);
        assert_eq!(Fate::of(false, false), Fate::Used);
    }

    #[test]
    fn nothing_is_written_unless_asked_for() {
        let mut journal = Journal::default();
        journal.note(Fate::Surplus, Some(5));
        assert!(journal.take().is_empty());
    }

    #[test]
    fn entries_keep_fate_and_stamp_until_taken() {
        let mut journal = Journal::default();
        journal.start();
        let before = now_ticks();
        journal.note(Fate::Used, Some(7));
        journal.note(Fate::LetGo, None);
        let entries = journal.take();
        assert_eq!(
            entries.iter().map(|e| [e[0], e[1]]).collect::<Vec<_>>(),
            [[0, 7], [4, -1]]
        );
        assert!(entries[0][2] >= before && entries[1][2] >= entries[0][2]);
        // Taken ones are gone; the journal goes on.
        assert!(journal.take().is_empty());
        journal.note(Fate::Held, Some(9));
        assert_eq!(journal.take().len(), 1);
    }
}
