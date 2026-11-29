//! One row per presented frame, on the same clock Windows Graphics Capture
//! stamps its frames with (QPC, in 100 ns ticks). Rows stay in memory and are
//! written when the run ends, so logging does no file work per frame.
// The QPC clock is only reachable through FFI.
#![allow(unsafe_code, reason = "Win32 performance counter is FFI only")]

use std::io::Write;
use std::path::PathBuf;

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

/// What DXGI says about presents (`DXGI_FRAME_STATISTICS`). `shown_*` describe
/// the newest present known to have reached the screen; `sync_*` are a later
/// refresh and its time, from which the time of `shown_refresh` follows. All
/// zero while DXGI has no statistics.
#[derive(Debug, Clone, Copy, Default)]
pub struct PresentStats {
    /// The present just made.
    pub present_id: u32,
    pub shown_id: u32,
    pub shown_refresh: u32,
    pub sync_refresh: u32,
    /// QPC time of `sync_refresh`, in 100 ns ticks.
    pub sync_ticks: i64,
}

/// A QPC counter value in 100 ns ticks.
#[must_use]
pub fn qpc_ticks(count: i64) -> i64 {
    let mut frequency = 0i64;
    // SAFETY: valid out-pointer; cannot fail on supported Windows.
    let _ = unsafe { QueryPerformanceFrequency(&mut frequency) };
    let ticks = i128::from(count) * 10_000_000 / i128::from(frequency.max(1));
    i64::try_from(ticks).unwrap_or(i64::MAX)
}

/// Now on the QPC clock, in 100 ns ticks.
#[must_use]
pub fn now_ticks() -> i64 {
    let mut count = 0i64;
    // SAFETY: valid out-pointer.
    let _ = unsafe { QueryPerformanceCounter(&mut count) };
    qpc_ticks(count)
}

#[derive(Debug, Clone, Copy)]
pub struct Row {
    pub frame: u32,
    /// Just before and after `Present`.
    pub before: i64,
    pub after: i64,
    pub stats: PresentStats,
    /// Index of the timeline phase, -1 without a timeline.
    pub phase: i32,
}

pub struct FrameLog {
    path: PathBuf,
    rows: Vec<Row>,
}

impl FrameLog {
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            // Ten minutes at 240 fps without growing mid-run.
            rows: Vec::with_capacity(144_000),
        }
    }

    pub fn record(&mut self, row: Row) {
        self.rows.push(row);
    }

    /// # Errors
    /// When the file cannot be written.
    pub fn write(&self) -> std::io::Result<()> {
        let mut out = std::io::BufWriter::new(std::fs::File::create(&self.path)?);
        writeln!(
            out,
            "frame,present_before,present_after,present_id,shown_id,shown_refresh,sync_refresh,sync_qpc,phase"
        )?;
        for r in &self.rows {
            let s = r.stats;
            writeln!(
                out,
                "{},{},{},{},{},{},{},{},{}",
                r.frame,
                r.before,
                r.after,
                s.present_id,
                s.shown_id,
                s.shown_refresh,
                s.sync_refresh,
                s.sync_ticks,
                r.phase
            )?;
        }
        out.flush()
    }
}
