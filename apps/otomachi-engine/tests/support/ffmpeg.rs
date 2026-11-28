//! ffprobe / ffmpeg checks of saved clips.

#![allow(
    dead_code,
    reason = "each test binary that includes this uses a different part of it"
)]

use std::path::Path;
use std::process::Command;

pub fn tool_available(name: &str) -> bool {
    Command::new(name)
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// ffprobe's output for `arguments` on `path`; `None`, after saying so, when it
/// is not installed.
///
/// # Panics
/// If ffprobe fails.
pub fn probe(path: &Path, arguments: &[&str]) -> Option<String> {
    let out = match Command::new("ffprobe")
        .args(["-v", "error"])
        .args(arguments)
        .arg(path)
        .output()
    {
        Ok(out) => out,
        Err(e) => {
            eprintln!("SKIP ffprobe validation: {e}");
            return None;
        }
    };
    assert!(out.status.success(), "ffprobe failed: {out:?}");
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Decodes the whole clip: ffmpeg must report nothing, not even warnings such
/// as non-monotonic timestamps. Skips when ffmpeg is not installed.
///
/// # Panics
/// If ffmpeg fails or reports anything.
pub fn assert_decodes_cleanly(path: &Path) {
    let out = match Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-f", "null", "-"])
        .output()
    {
        Ok(out) => out,
        Err(e) => {
            eprintln!("SKIP ffmpeg validation: {e}");
            return;
        }
    };
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "ffmpeg failed: {stderr}");
    assert!(stderr.trim().is_empty(), "ffmpeg reported: {stderr}");
}
