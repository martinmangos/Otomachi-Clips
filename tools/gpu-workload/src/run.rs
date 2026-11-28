//! The frame loop: calibration, the measured window and the report.

use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use otomachi_gpu_workload::frame_log::{FrameLog, Row, now_ticks};
use otomachi_gpu_workload::marker;
use otomachi_gpu_workload::metrics::{self, Distribution, FrameSummary};

use crate::args::{Args, MAX_ITERATIONS};
use crate::render::{Constants, Renderer};
use crate::timing::Limiter;
use crate::window;

/// The result written on standard output.
#[derive(Debug, serde::Serialize)]
struct Report {
    adapter: String,
    width: u32,
    height: u32,
    fps_limit: u32,
    vsync: bool,
    seed: u32,
    iterations: u32,
    cpu_us: u64,
    first_frame: u32,
    last_frame: u32,
    frames: FrameSummary,
    gpu_ms: Distribution,
}

#[derive(Debug, PartialEq)]
enum Command {
    Begin,
    End,
}

/// Reads commands on a thread; end of input means `end`.
fn commands() -> mpsc::Receiver<Command> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let command = match line.trim() {
                "begin" => Command::Begin,
                "end" => Command::End,
                _ => continue,
            };
            if tx.send(command).is_err() {
                return;
            }
        }
        let _ = tx.send(Command::End);
    });
    rx
}

/// Spins for the simulated game logic of one frame.
fn burn(duration: Duration) {
    let until = Instant::now() + duration;
    while Instant::now() < until {
        std::hint::spin_loop();
    }
}

/// Steers the iteration count towards the GPU time target, one step a second.
struct Calibration {
    target_ms: f64,
    until: Instant,
    next_step: Instant,
}

impl Calibration {
    fn step(&mut self, iterations: &mut u32, recent: &mut VecDeque<f64>) {
        if Instant::now() < self.next_step || recent.is_empty() {
            return;
        }
        self.next_step += Duration::from_millis(500);
        let times: Vec<f64> = recent.drain(..).collect();
        let median = metrics::distribution(&times).median.max(0.01);
        // Bounded steps: a bad sample must not jump to a driver timeout.
        let factor = (self.target_ms / median).clamp(0.5, 2.0);
        let next = (f64::from((*iterations).max(1)) * factor).round() as u32;
        *iterations = next.clamp(1, MAX_ITERATIONS);
    }
}

#[derive(Default)]
struct Window {
    measuring: bool,
    last: Option<Instant>,
    frame_ms: Vec<f64>,
    gpu_ms: Vec<f64>,
    first_frame: u32,
    last_frame: u32,
}

impl Window {
    fn begin(&mut self, frame: u32) {
        *self = Self {
            measuring: true,
            frame_ms: Vec::with_capacity(1 << 17),
            gpu_ms: Vec::with_capacity(1 << 17),
            first_frame: frame,
            ..Self::default()
        };
    }

    fn presented(&mut self, frame: u32) {
        let now = Instant::now();
        if let Some(last) = self.last.replace(now) {
            self.frame_ms.push((now - last).as_secs_f64() * 1000.0);
        }
        self.last_frame = frame;
    }
}

fn report(args: &Args, renderer: &Renderer, iterations: u32, window: &Window) -> Report {
    Report {
        adapter: renderer.adapter.clone(),
        width: args.width,
        height: args.height,
        fps_limit: args.fps,
        vsync: args.vsync,
        seed: args.seed,
        iterations,
        cpu_us: args.cpu_us,
        first_frame: window.first_frame,
        last_frame: window.last_frame,
        frames: metrics::summarize(&window.frame_ms),
        gpu_ms: metrics::distribution(&window.gpu_ms),
    }
}

fn write_line(value: &impl serde::Serialize) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    serde_json::to_writer(&mut out, value)?;
    out.write_all(b"\n")?;
    out.flush()
}

struct Loop {
    args: Args,
    renderer: Renderer,
    limiter: Option<Limiter>,
    calibration: Option<Calibration>,
    iterations: u32,
    frame: u32,
    recent_gpu: VecDeque<f64>,
    window: Window,
    log: Option<FrameLog>,
}

impl Loop {
    fn constants(&self) -> Constants {
        let cells = marker::encode(self.frame);
        Constants {
            frame: self.frame,
            iterations: self.iterations,
            seed: self.args.seed,
            marker_height: (f64::from(self.args.height) * marker::HEIGHT_FRACTION) as u32,
            resolution: [self.args.width as f32, self.args.height as f32],
            cells: [cells as u32, (cells >> 32) as u32],
        }
    }

    fn step(&mut self) -> windows::core::Result<()> {
        if let Some(limiter) = self.limiter.as_mut() {
            limiter.wait();
        }
        if self.args.cpu_us > 0 {
            burn(Duration::from_micros(self.args.cpu_us));
        }
        let constants = self.constants();
        let before = now_ticks();
        self.renderer
            .frame(&constants, self.args.vsync, &mut self.recent_gpu)?;
        if let Some(log) = self.log.as_mut() {
            log.record(Row {
                frame: self.frame,
                before,
                after: now_ticks(),
                stats: self.renderer.present_stats(),
            });
        }
        self.window.presented(self.frame);
        self.frame = self.frame.wrapping_add(1);
        if let Some(calibration) = self.calibration.as_mut() {
            calibration.step(&mut self.iterations, &mut self.recent_gpu);
            if Instant::now() >= calibration.until {
                self.calibration = None;
                // The runner reads this to reuse the same load in every run.
                let _ = write_line(&serde_json::json!({ "calibrated": self.iterations }));
            }
        } else if self.window.measuring {
            self.window.gpu_ms.extend(self.recent_gpu.drain(..));
        } else {
            self.recent_gpu.clear();
        }
        Ok(())
    }
}

pub fn run(mut args: Args) -> Result<(), Box<dyn std::error::Error>> {
    window::make_dpi_aware();
    if args.width == 0 || args.height == 0 {
        (args.width, args.height) = window::primary_screen();
    }
    let hwnd = window::create(&args.title, args.width, args.height)?;
    let renderer = Renderer::new(hwnd, args.width, args.height, args.adapter)?;
    let now = Instant::now();
    let calibration = args.target_gpu_ms.map(|target_ms| Calibration {
        target_ms,
        until: now + Duration::from_secs(args.calibrate_seconds),
        next_step: now + Duration::from_millis(500),
    });
    let mut state = Loop {
        limiter: Limiter::new(args.fps)?,
        calibration,
        iterations: args.iterations,
        frame: 0,
        recent_gpu: VecDeque::new(),
        window: Window::default(),
        log: args.frame_log.clone().map(FrameLog::new),
        renderer,
        args,
    };
    state.step()?;
    write_line(&serde_json::json!({ "ready": state.renderer.adapter }))?;
    let commands = commands();
    let deadline = now + Duration::from_secs(state.args.max_seconds);
    while window::pump() && Instant::now() < deadline {
        match commands.try_recv() {
            Ok(Command::Begin) => state.window.begin(state.frame),
            Ok(Command::End) => break,
            Err(_) => {}
        }
        state.step()?;
    }
    // Before the report: whoever reads it expects the log on disk.
    if let Some(log) = &state.log {
        log.write()?;
    }
    write_line(&report(
        &state.args,
        &state.renderer,
        state.iterations,
        &state.window,
    ))?;
    Ok(())
}
