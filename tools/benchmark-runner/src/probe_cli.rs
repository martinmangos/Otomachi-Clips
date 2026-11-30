//! The `probe` and `cursor` commands.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use crate::cursor::{self, Pattern};
use crate::probe::{self, Options};
use crate::probe_report;
use crate::process::Job;
use crate::scenario::Load;
use crate::workload::{self, Workload};

/// Frame number to the end of its `Present`, from the workload's frame log.
fn presents(path: &Path) -> Result<HashMap<u32, i64>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("frame log: {e}"))?;
    Ok(text
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split(',');
            let frame = fields.next()?.parse().ok()?;
            let after = fields.nth(1)?.parse().ok()?;
            Some((frame, after))
        })
        .collect())
}

struct ProbeArgs {
    options: Options,
    /// The workload to launch and capture; without it, an existing window.
    spawn: Option<Load>,
    iterations: u32,
    /// Read after the capture: the workload writes it when it ends.
    frame_log: Option<std::path::PathBuf>,
}

/// `WIDTHxHEIGHT@FPS` (0 fps = uncapped) on the integrated GPU.
fn load(text: &str) -> Result<Load, String> {
    let bad = || format!("bad --spawn {text}: expected WIDTHxHEIGHT@FPS");
    let (size, fps) = text.split_once('@').ok_or_else(bad)?;
    let (width, height) = size.split_once('x').ok_or_else(bad)?;
    let number = |v: &str| v.parse::<u32>().map_err(|_| bad());
    Ok(Load {
        name: "probe".into(),
        adapter: "minimum-power".into(),
        width: number(width)?,
        height: number(height)?,
        fps: number(fps)?,
        target_gpu_ms: 0.0,
        cpu_us: 0,
        timeline: None,
        scene: None,
        clicks: false,
        click_gaps: false,
    })
}

fn parse_probe(args: &[String]) -> Result<ProbeArgs, String> {
    let title = args.first().ok_or("probe needs a window title")?;
    let mut parsed = ProbeArgs {
        options: Options {
            title: title.clone(),
            seconds: 20,
            out: "probe".into(),
            cursor: true,
            min_interval: 10_000,
            monitor: false,
            stall: Duration::ZERO,
        },
        spawn: None,
        iterations: 100,
        frame_log: None,
    };
    let mut adapter = None;
    let mut rest = args[1..].iter();
    while let Some(name) = rest.next() {
        match name.as_str() {
            "--no-cursor" => parsed.options.cursor = false,
            "--monitor" => parsed.options.monitor = true,
            _ => {
                let value = rest.next().ok_or_else(|| format!("{name} needs a value"))?;
                let number = || value.parse::<i64>().map_err(|_| format!("bad {name}"));
                match name.as_str() {
                    "--seconds" => parsed.options.seconds = number()?.unsigned_abs(),
                    "--min-interval-us" => parsed.options.min_interval = number()? * 10,
                    "--out" => parsed.options.out = value.into(),
                    "--frame-log" => parsed.frame_log = Some(value.into()),
                    "--spawn" => parsed.spawn = Some(load(value)?),
                    "--adapter" => adapter = Some(value.clone()),
                    "--stall-ms" => {
                        parsed.options.stall = Duration::from_millis(number()?.unsigned_abs());
                    }
                    "--iterations" => {
                        parsed.iterations = u32::try_from(number()?).map_err(|e| e.to_string())?;
                    }
                    other => return Err(format!("unknown option {other}")),
                }
            }
        }
    }
    if let (Some(spawned), Some(adapter)) = (parsed.spawn.as_mut(), adapter) {
        spawned.adapter = adapter;
    }
    Ok(parsed)
}

/// The workload `--spawn` asked for, running and showing its first frame.
fn spawn(args: &ProbeArgs, load: &Load, job: &Job, log: &Path) -> Result<Workload, String> {
    let executable = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .with_file_name("gpu-workload.exe");
    let options = workload::Options {
        load,
        title: &args.options.title,
        seed: 1,
        iterations: Some(args.iterations),
        calibrate_seconds: 0,
        max_seconds: args.options.seconds + 30,
        frame_log: Some(log),
        timeline: load.timeline.as_deref(),
    };
    let workload = Workload::start(&executable, &options, job)?;
    workload.ready()?;
    Ok(workload)
}

/// Writes `<out>.csv` (every delivery) and `<out>.json` (the summary), and with
/// `--spawn` also the workload's `<out>.frames.csv`.
pub fn probe(args: &[String]) -> Result<bool, String> {
    let mut parsed = parse_probe(args)?;
    let job = Job::new().map_err(|e| e.to_string())?;
    let spawned = match parsed.spawn.clone() {
        Some(load) => {
            let log = parsed.options.out.with_extension("frames.csv");
            let workload = spawn(&parsed, &load, &job, &log)?;
            parsed.frame_log = Some(log);
            Some(workload)
        }
        None => None,
    };
    let options = parsed.options;
    let deliveries = probe::capture(&options)?;
    // The picture is the window (or monitor) captured; 1 % of it is "small".
    let pixels = probe::picture_pixels(&options)?;
    if let Some(workload) = spawned {
        workload.finish()?;
    }
    let frame_log = parsed.frame_log;
    let presents = frame_log.as_deref().map(presents).transpose();
    let presents = presents.unwrap_or_else(|e| {
        eprintln!("{e}");
        None
    });
    let summary = probe_report::summarize(&deliveries, pixels, presents.as_ref());
    probe_report::write_csv(&options.out.with_extension("csv"), &deliveries)
        .map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?;
    std::fs::write(options.out.with_extension("json"), &json).map_err(|e| e.to_string())?;
    println!("{json}");
    Ok(!deliveries.is_empty())
}

/// `hazard [--trials n] [--pool n] [--via copy|convert|unsent]
/// [--spawn WIDTHxHEIGHT@FPS] [--adapter minimum-power|high-performance]`:
/// whether Windows waits
/// for queued GPU work before reusing a frame it got back (ADR-046). `false`
/// when some read saw a later picture than the one handed over.
pub fn hazard(args: &[String]) -> Result<bool, String> {
    let title = format!("OtomachiHazard-{}", std::process::id());
    let mut parsed = parse_probe(std::slice::from_ref(&title))?;
    let (mut trials, mut pool) = (40, crate::hazard::ENGINE_POOL_SIZE);
    let mut via = crate::hazard::Via::Convert;
    let mut wanted = load("1280x720@120")?;
    let mut rest = args.iter();
    while let Some(name) = rest.next() {
        let value = rest.next().ok_or_else(|| format!("{name} needs a value"))?;
        match name.as_str() {
            "--trials" => trials = value.parse().map_err(|_| "bad --trials")?,
            "--spawn" => wanted = load(value)?,
            "--adapter" => wanted.adapter.clone_from(value),
            "--via" => {
                via = match value.as_str() {
                    "copy" => crate::hazard::Via::Copy,
                    "convert" => crate::hazard::Via::Convert,
                    "unsent" => crate::hazard::Via::Unsent,
                    _ => return Err("--via takes copy, convert or unsent".into()),
                };
            }
            "--pool" => pool = value.parse().map_err(|_| "bad --pool")?,
            other => return Err(format!("unknown option {other}")),
        }
    }
    parsed.options.seconds = 60;
    parsed.iterations = 20;
    let job = Job::new().map_err(|e| e.to_string())?;
    let log = std::env::temp_dir().join(format!("{title}.frames.csv"));
    let workload = spawn(&parsed, &wanted, &job, &log)?;
    let readings = crate::hazard::run(&title, trials, pool, via);
    workload.finish()?;
    let _ = std::fs::remove_file(&log);
    let readings = readings?;
    let mut changed_after_give_back = 0;
    for give_back in [true, false] {
        let of: Vec<_> = readings.iter().filter(|(g, _)| *g == give_back).collect();
        let later: Vec<i64> = of
            .iter()
            .map(|(_, r)| i64::from(r.read) - i64::from(r.handed_over))
            .filter(|d| *d != 0)
            .collect();
        let seen: Vec<_> = of.iter().map(|(_, r)| r.deliveries).collect();
        let held: u32 = seen.iter().map(|d| d.held).sum();
        let last = seen.iter().map(|d| d.last_held_ms).max().unwrap_or(0);
        let reused = seen.iter().filter(|d| d.reused_while_held).count();
        let out_of_order: u32 = seen.iter().map(|d| d.out_of_order).sum();
        let own = seen.iter().filter(|d| d.reused_out_of_order).count();
        println!(
            "{}: {} reads, {} saw another picture (frames later: {:?}); \
             {:.1} deliveries while each read was held back (latest at {last} ms); \
             its buffer was delivered again during {reused}; {out_of_order} deliveries \
             stamped older than an earlier one ({own} on that buffer)",
            if give_back {
                "frame given back before the read ran"
            } else {
                "frame held until the read ran (control)"
            },
            of.len(),
            later.len(),
            later,
            f64::from(held) / of.len().max(1) as f64,
        );
        if give_back {
            changed_after_give_back = later.len();
        }
    }
    Ok(!readings.is_empty() && changed_after_give_back == 0)
}

/// `cursor <still|circle|sweep> <x> <y> <radius> <seconds>`
pub fn move_cursor(args: &[String]) -> Result<bool, String> {
    let [pattern, x, y, radius, seconds] = args else {
        return Err("cursor needs: pattern x y radius seconds".into());
    };
    let number = |v: &String| v.parse::<i32>().map_err(|_| format!("bad number {v}"));
    cursor::run(
        Pattern::parse(pattern)?,
        (number(x)?, number(y)?),
        number(radius)?,
        Duration::from_secs(u64::from(number(seconds)?.unsigned_abs())),
    )?;
    Ok(true)
}
