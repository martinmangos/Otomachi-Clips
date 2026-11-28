//! Perf tool (ADR-027): a topmost fullscreen D3D11 flip-discard window that
//! changes colour on every vblank (Present with sync interval 1). A reliable
//! source to verify capture at 60/120 fps.
//!
//! Run: `cargo run --release -p otomachi-capture-win --example flip_source -- [seconds] [clears] [irregular]`
//! (default 600 s and 100 extra full-screen clears per frame as GPU load; kill
//! the process to stop earlier).
//!
//! The default mode **strobes the whole screen**: do not use it near anyone with
//! photosensitivity. `irregular` is the calm mode: the screen stays an almost
//! constant dark grey and frames are presented every 1, 1 and 2 vblanks (about
//! 3/4 of the refresh rate), like a game that cannot hold the refresh rate.

#[cfg(windows)]
#[path = "flip_source/window.rs"]
mod window;

#[cfg(windows)]
fn main() -> windows::core::Result<()> {
    let argument = |n: usize| std::env::args().nth(n);
    let options = window::Options {
        seconds: argument(1).and_then(|s| s.parse().ok()).unwrap_or(600),
        extra_clears: argument(2).and_then(|s| s.parse().ok()).unwrap_or(100),
        irregular: argument(3).is_some_and(|s| s == "irregular"),
    };
    window::FlipWindow::open()?.run(&options)
}

#[cfg(not(windows))]
fn main() {}
