//! Command line of the workload.

use crate::render::{Preference, Scene};

pub const HELP: &str = "gpu-workload [OPTIONS]
  --width N --height N     render size in pixels (default 1920x1080; 0 = primary screen)
  --fps N                  frame limit, 0 = uncapped (default 60)
  --iterations N           per-pixel loop: the GPU load (default 0)
  --target-gpu-ms X        steer --iterations until a frame takes X ms of GPU time,
                           for --calibrate-seconds, then keep it
  --calibrate-seconds N    (default 8)
  --cpu-us N               busy CPU time per frame, in microseconds
  --adapter default|high-performance|minimum-power
  --vsync                  present on vertical blank
  --seed N                 (default 1)
  --title TEXT             window title (default OtomachiBench)
  --max-seconds N          safety limit (default 900)
  --frame-log PATH         CSV of every present (QPC ticks, DXGI statistics)
  --left N --top N         window position in desktop pixels (default 0 0)
  --scene bars|world       what to draw (default bars)
  --clicks PATH            play a short click every half second on the default
                           output and write when each one played (audible)
  --click-gaps             with --clicks, stop the sound for a while every
                           few seconds
  --reference FILE         no window: write the pictures of the frame numbers
                           listed in FILE to standard output as raw BGRA
  --timeline PATH          phases whose load changes over time; their fps and
                           CPU time replace --fps and --cpu-us, and --iterations
                           is the load a phase's gpu = 1.0 stands for

Lines on standard input: `begin` starts the measured window. `freeze` closes
it but keeps drawing, so a recorder can still save while the window shows the
load. `end` (or end of input) writes one JSON report line and exits.";

/// Most per-pixel iterations: far below the 2 s driver timeout at 4K.
pub const MAX_ITERATIONS: u32 = 3000;

#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub iterations: u32,
    pub target_gpu_ms: Option<f64>,
    pub calibrate_seconds: u64,
    pub cpu_us: u64,
    pub adapter: Preference,
    pub vsync: bool,
    pub seed: u32,
    pub title: String,
    pub max_seconds: u64,
    pub frame_log: Option<std::path::PathBuf>,
    pub timeline: Option<std::path::PathBuf>,
    /// Top left corner, in desktop pixels.
    pub position: (i32, i32),
    pub scene: Scene,
    /// CSV of the clicks played, for audio/video sync.
    pub clicks: Option<std::path::PathBuf>,
    pub click_gaps: bool,
    /// Frame numbers to draw off screen instead of running.
    pub reference: Option<std::path::PathBuf>,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 60,
            iterations: 0,
            target_gpu_ms: None,
            calibrate_seconds: 8,
            cpu_us: 0,
            adapter: Preference::Default,
            vsync: false,
            seed: 1,
            title: "OtomachiBench".into(),
            max_seconds: 900,
            frame_log: None,
            timeline: None,
            position: (0, 0),
            scene: Scene::Bars,
            clicks: None,
            click_gaps: false,
            reference: None,
        }
    }
}

fn number<T: std::str::FromStr>(name: &str, value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("{name}: not a valid number: {value}"))
}

fn adapter(value: &str) -> Result<Preference, String> {
    match value {
        "default" => Ok(Preference::Default),
        "high-performance" => Ok(Preference::HighPerformance),
        "minimum-power" => Ok(Preference::MinimumPower),
        other => Err(format!("--adapter: unknown preference {other}")),
    }
}

fn scene(value: &str) -> Result<Scene, String> {
    match value {
        "bars" => Ok(Scene::Bars),
        "world" => Ok(Scene::World),
        other => Err(format!("--scene: unknown scene {other}")),
    }
}

fn set(args: &mut Args, name: &str, value: &str) -> Result<(), String> {
    match name {
        "--width" => args.width = number(name, value)?,
        "--height" => args.height = number(name, value)?,
        "--fps" => args.fps = number(name, value)?,
        "--iterations" => args.iterations = number::<u32>(name, value)?.min(MAX_ITERATIONS),
        "--target-gpu-ms" => args.target_gpu_ms = Some(number(name, value)?),
        "--calibrate-seconds" => args.calibrate_seconds = number(name, value)?,
        "--cpu-us" => args.cpu_us = number(name, value)?,
        "--adapter" => args.adapter = adapter(value)?,
        "--scene" => args.scene = scene(value)?,
        "--reference" => args.reference = Some(value.into()),
        "--clicks" => args.clicks = Some(value.into()),
        "--seed" => args.seed = number(name, value)?,
        "--title" => args.title = value.to_string(),
        "--max-seconds" => args.max_seconds = number(name, value)?,
        "--frame-log" => args.frame_log = Some(value.into()),
        "--timeline" => args.timeline = Some(value.into()),
        "--left" => args.position.0 = number(name, value)?,
        "--top" => args.position.1 = number(name, value)?,
        other => return Err(format!("unknown option {other}")),
    }
    Ok(())
}

/// # Errors
/// Unknown options, missing values or values that do not parse.
pub fn parse(mut input: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut args = Args::default();
    while let Some(name) = input.next() {
        match name.as_str() {
            "--vsync" => args.vsync = true,
            "--click-gaps" => args.click_gaps = true,
            _ => {
                let value = input
                    .next()
                    .ok_or_else(|| format!("{name} needs a value"))?;
                set(&mut args, &name, &value)?;
            }
        }
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str) -> Result<Args, String> {
        parse(text.split_whitespace().map(str::to_string))
    }

    #[test]
    fn options_parse_and_the_load_is_capped() {
        let args = run("--width 1280 --fps 0 --vsync --iterations 999999 --adapter minimum-power")
            .unwrap();
        assert_eq!((args.width, args.fps, args.vsync), (1280, 0, true));
        assert_eq!(args.iterations, MAX_ITERATIONS);
        assert_eq!(args.adapter, Preference::MinimumPower);
        assert!(run("--fps").is_err());
        assert!(run("--bogus 1").is_err());
        assert_eq!(run("--scene world").unwrap().scene, Scene::World);
        assert!(run("--scene cube").is_err());
    }
}
