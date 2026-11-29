//! Is a recorded clip right? Container and timestamps with `ffprobe`, a full
//! decode with `ffmpeg`, and the workload's frame marker in every frame.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use otomachi_gpu_workload::marker;

/// Width the marker strip is scaled to before reading it.
const STRIP_WIDTH: usize = marker::CELLS * 10;

/// What the marker sequence says about the recorded frames.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sequence {
    pub frames: usize,
    pub unreadable: usize,
    /// Frames showing the same workload frame as the one before.
    pub repeated: usize,
    /// Workload frames never recorded between the first and last one seen.
    pub missed: u64,
    pub out_of_order: usize,
    /// Longest run of workload frames missed at once.
    pub longest_gap: u32,
    /// How many times the picture moved on by 1, 2, 3... source frames between
    /// two clip frames: how regularly a faster source was sampled.
    #[serde(default)]
    pub steps: std::collections::BTreeMap<u32, u32>,
}

/// Analyses the frame numbers read from consecutive clip frames.
pub fn sequence(numbers: &[Option<u32>]) -> Sequence {
    let mut out = Sequence {
        frames: numbers.len(),
        ..Sequence::default()
    };
    let mut last: Option<u32> = None;
    for number in numbers {
        let Some(number) = *number else {
            out.unreadable += 1;
            continue;
        };
        if let Some(previous) = last {
            if number == previous {
                out.repeated += 1;
            } else if number < previous {
                out.out_of_order += 1;
            } else {
                *out.steps.entry(number - previous).or_default() += 1;
                let gap = number - previous - 1;
                out.missed += u64::from(gap);
                out.longest_gap = out.longest_gap.max(gap);
            }
        }
        last = Some(number);
    }
    out
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClipReport {
    pub bytes: u64,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub duration_seconds: f64,
    pub video_frames: usize,
    pub has_audio: bool,
    pub starts_with_keyframe: bool,
    pub pts_increasing: bool,
    pub decode_errors: String,
    pub sequence: Sequence,
    /// Workload frame of every readable clip frame, in clip order.
    #[serde(default)]
    pub markers: Vec<u32>,
    /// Why the clip fails; empty when it passes.
    pub failures: Vec<String>,
}

/// `ffmpeg` and `ffprobe`, from `OTOMACHI_FFMPEG_DIR` or the `PATH`.
pub fn tool(name: &str) -> PathBuf {
    std::env::var_os("OTOMACHI_FFMPEG_DIR")
        .map_or_else(|| PathBuf::from(name), |dir| Path::new(&dir).join(name))
}

fn output(mut command: Command) -> Result<std::process::Output, String> {
    command
        .output()
        .map_err(|e| format!("cannot run ffmpeg/ffprobe (set OTOMACHI_FFMPEG_DIR): {e}"))
}

fn probe(path: &Path, report: &mut ClipReport) -> Result<(), String> {
    let mut command = Command::new(tool("ffprobe"));
    command.args([
        "-v", "error", "-of", "json", "-show_entries",
        "stream=codec_type,codec_name,width,height:format=duration:packet=pts_time,flags,codec_type",
    ]);
    command.arg(path);
    let out = output(command)?;
    let json: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("ffprobe: {e}"))?;
    for stream in json["streams"].as_array().into_iter().flatten() {
        if stream["codec_type"] == "video" {
            report.codec = stream["codec_name"].as_str().unwrap_or_default().into();
            report.width = stream["width"].as_u64().unwrap_or_default() as u32;
            report.height = stream["height"].as_u64().unwrap_or_default() as u32;
        } else if stream["codec_type"] == "audio" {
            report.has_audio = true;
        }
    }
    report.duration_seconds = json["format"]["duration"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .unwrap_or_default();
    packets(&json, report);
    Ok(())
}

fn packets(json: &serde_json::Value, report: &mut ClipReport) {
    let video: Vec<&serde_json::Value> = json["packets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["codec_type"] == "video")
        .collect();
    report.video_frames = video.len();
    report.starts_with_keyframe = video
        .first()
        .and_then(|p| p["flags"].as_str())
        .is_some_and(|f| f.starts_with('K'));
    // The engine writes no B-frames, so presentation order is file order.
    let times: Vec<f64> = video
        .iter()
        .filter_map(|p| p["pts_time"].as_str()?.parse().ok())
        .collect();
    report.pts_increasing = times.len() == video.len() && times.windows(2).all(|w| w[1] > w[0]);
}

fn decode_errors(path: &Path) -> Result<String, String> {
    let mut command = Command::new(tool("ffmpeg"));
    command.args(["-v", "error", "-nostdin", "-i"]).arg(path);
    command.args(["-f", "null", "-"]);
    let out = output(command)?;
    let text = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !out.status.success() && text.is_empty() {
        return Ok(format!("ffmpeg exit {}", out.status));
    }
    Ok(text.chars().take(400).collect())
}

/// The marker of every frame: the middle half of the strip, one row.
fn markers(path: &Path) -> Result<Vec<Option<u32>>, String> {
    let strip = marker::HEIGHT_FRACTION;
    let filter = format!(
        "crop=iw:ih*{}:0:ih*{},scale={STRIP_WIDTH}:1:flags=area,format=gray",
        strip / 2.0,
        strip / 4.0
    );
    let mut command = Command::new(tool("ffmpeg"));
    command.args(["-v", "error", "-nostdin", "-i"]).arg(path);
    command.args([
        "-vf",
        &filter,
        "-fps_mode",
        "passthrough",
        "-f",
        "rawvideo",
        "-",
    ]);
    let out = output(command)?;
    Ok(out
        .stdout
        .chunks_exact(STRIP_WIDTH)
        .map(|row| {
            let cells = std::array::from_fn(|c| row[marker::cell_centre(c, STRIP_WIDTH)]);
            marker::decode(&cells)
        })
        .collect())
}

fn judge(report: &mut ClipReport, expected_seconds: f64, fps: u32) {
    let mut fail = |condition: bool, message: String| {
        if condition {
            report.failures.push(message);
        }
    };
    fail(report.video_frames == 0, "no video".into());
    fail(
        !report.starts_with_keyframe,
        "does not start with a keyframe".into(),
    );
    fail(!report.pts_increasing, "timestamps do not increase".into());
    fail(!report.decode_errors.is_empty(), "decode errors".into());
    // A replay starts on a keyframe, so up to one second may be cut.
    fail(
        report.duration_seconds < expected_seconds - 1.2
            || report.duration_seconds > expected_seconds + 1.2,
        format!(
            "duration {:.2} s, expected about {expected_seconds} s",
            report.duration_seconds
        ),
    );
    let expected_frames = report.duration_seconds * f64::from(fps);
    fail(
        (report.video_frames as f64 - expected_frames).abs() > f64::from(fps),
        format!(
            "{} frames in {:.2} s",
            report.video_frames, report.duration_seconds
        ),
    );
    let s = &report.sequence;
    fail(
        s.out_of_order > 0,
        format!("{} frames out of order", s.out_of_order),
    );
    fail(
        s.unreadable * 50 > s.frames,
        format!("{} of {} frame markers unreadable", s.unreadable, s.frames),
    );
}

/// For a load that draws at least as fast as the clip: a clip that mostly
/// repeats one picture did not record it. Windows stops composing the desktop
/// while the screen is locked or off, and such a run measures nothing.
pub fn require_new_pictures(report: &mut ClipReport) {
    let s = &report.sequence;
    if s.repeated * 2 > s.frames {
        report.failures.push(format!(
            "{} of {} frames repeat the one before: was the screen locked or off?",
            s.repeated, s.frames
        ));
    }
}

/// Validates the clip of a workload recording of about `expected_seconds`.
pub fn validate(path: &Path, expected_seconds: f64, fps: u32) -> Result<ClipReport, String> {
    let mut report = ClipReport {
        bytes: std::fs::metadata(path).map_err(|e| e.to_string())?.len(),
        ..ClipReport::default()
    };
    probe(path, &mut report)?;
    report.decode_errors = decode_errors(path)?;
    let numbers = markers(path)?;
    report.sequence = sequence(&numbers);
    report.markers = numbers.into_iter().flatten().collect();
    judge(&mut report, expected_seconds, fps);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeats_gaps_and_disorder_are_counted() {
        let numbers = [Some(5), Some(6), Some(6), Some(9), None, Some(10), Some(8)];
        let s = sequence(&numbers);
        let steps = [(1, 2), (3, 1)].into_iter().collect();
        assert_eq!(
            s,
            Sequence {
                frames: 7,
                unreadable: 1,
                repeated: 1,
                missed: 2,
                out_of_order: 1,
                longest_gap: 2,
                steps,
            }
        );
    }

    #[test]
    fn a_clip_that_mostly_stands_still_fails() {
        let mut report = ClipReport::default();
        report.sequence.frames = 855;
        report.sequence.repeated = 427;
        require_new_pictures(&mut report);
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        report.sequence.repeated = 800;
        require_new_pictures(&mut report);
        assert!(report.failures[0].contains("locked"));
    }

    #[test]
    fn a_short_or_disordered_clip_fails() {
        let mut report = ClipReport {
            video_frames: 300,
            starts_with_keyframe: true,
            pts_increasing: true,
            duration_seconds: 5.0,
            ..ClipReport::default()
        };
        judge(&mut report, 15.0, 60);
        assert_eq!(report.failures.len(), 1, "{:?}", report.failures);
        report.failures.clear();
        judge(&mut report, 5.0, 60);
        assert!(report.failures.is_empty(), "{:?}", report.failures);
    }
}
