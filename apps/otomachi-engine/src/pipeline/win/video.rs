//! The video loop of one pipeline generation: one frame slot per iteration.

use super::cut::CutState;
use super::encoding::Held;
use super::*;
use crate::pipeline::{
    CfrClock, FramePacer, STATS_LOG_INTERVAL, StageMetrics, StatsSnapshot, log_stats,
};
use crate::sustained::SustainedRate;

/// Whether the pipeline goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Flow {
    Continue,
    /// The receiver is gone: stop quietly.
    Stop,
}

/// State of the loop. Its steps live in [`super::frames`] (which frame fills
/// the next slot) and [`super::encoding`] (encoding it).
pub(super) struct VideoLoop<'a> {
    pub(super) config: &'a PipelineConfig,
    pub(super) tx: &'a Sink,
    pub(super) stop: &'a AtomicBool,
    pub(super) paused: &'a AtomicBool,
    pub(super) stats: &'a PipelineStats,
    pub(super) rt: tokio::runtime::Runtime,
    pub(super) capture: WgcCapture,
    pub(super) audio: AudioLink,
    pub(super) pacer: FramePacer,
    pub(super) clock: CfrClock,
    pub(super) slack_ns: i64,
    pub(super) encoder: Option<MfVideoEncoder>,
    /// Sent right before the encoder's first packet: some MFTs (Intel Quick
    /// Sync) only expose the codec config once they have produced output.
    pub(super) pending_stream: Option<StreamInfo>,
    pub(super) held: Option<Held>,
    pub(super) last_thumb: Option<Instant>,
    /// Capture time of the first frame: the origin of the video timeline.
    pub(super) t0: Option<Instant>,
    was_paused: bool,
    last_stats: (Instant, StatsSnapshot),
    log_gpu_budget: bool,
    pub(super) sustained: SustainedRate,
    pub(super) encode_cost: Duration,
    /// Stage timings, only while benchmarking.
    pub(super) metrics: Option<StageMetrics>,
    pub(super) cut: CutState,
}

impl<'a> VideoLoop<'a> {
    pub(super) fn new(
        config: &'a PipelineConfig,
        (tx, stop, paused, stats): (&'a Sink, &'a AtomicBool, &'a AtomicBool, &'a PipelineStats),
        rt: tokio::runtime::Runtime,
        capture: WgcCapture,
        audio: AudioLink,
    ) -> Self {
        let pacer = FramePacer::new(config.fps);
        // shortcut: primary display only; a game on another monitor with a
        // different refresh rate just gets the 60 Hz fallback or the primary's.
        let slack_ns = crate::pipeline::repeat_slack_ns(
            pacer.interval_ns(),
            otomachi_capture_win::display_refresh_hz().unwrap_or(60.0),
        );
        let metrics = StageMetrics::from_environment(stats.snapshot());
        let mut capture = capture;
        if metrics.as_ref().is_some_and(StageMetrics::tracing) {
            capture.keep_journal();
        }
        Self {
            config,
            tx,
            stop,
            paused,
            stats,
            rt,
            capture,
            audio,
            pacer,
            clock: CfrClock::new(config.fps),
            slack_ns,
            encoder: None,
            pending_stream: None,
            held: None,
            last_thumb: None,
            t0: None,
            was_paused: false,
            last_stats: (Instant::now(), stats.snapshot()),
            log_gpu_budget: std::env::var_os("OTOMACHI_GPU_DIAGNOSTICS").is_some_and(|v| v == "1"),
            sustained: SustainedRate::new(config.fps),
            encode_cost: Duration::ZERO,
            metrics,
            cut: CutState::from_environment(),
        }
    }

    /// Runs until told to stop, the receiver goes away or capture fails.
    pub(super) fn run(&mut self) -> Result<(), OtomachiError> {
        while !self.stop.load(Ordering::SeqCst) {
            if self.wait_while_paused() {
                continue;
            }
            self.log_stats_when_due();
            if self.report_slow_encoder() == Flow::Stop {
                return Ok(());
            }
            let slot = match self.next_slot()? {
                frames::Slot::Skip => continue,
                frames::Slot::Stop => return Ok(()),
                frames::Slot::Encode(raw_pts) => raw_pts,
            };
            if self.encode_slot(slot)? == Flow::Stop {
                return Ok(());
            }
        }
        Ok(())
    }

    /// While paused, nothing is captured; on resume the timeline restarts.
    fn wait_while_paused(&mut self) -> bool {
        let paused = self.paused.load(Ordering::SeqCst);
        self.audio.set_paused(paused);
        if paused {
            if !self.was_paused {
                self.was_paused = true;
                self.audio.clear_origin();
                self.t0 = None;
                self.held = None;
            }
            std::thread::sleep(Duration::from_millis(50));
            return true;
        }
        if self.was_paused {
            self.was_paused = false;
            self.pacer = FramePacer::new(self.config.fps);
            self.clock = CfrClock::new(self.config.fps);
            if let Some(enc) = self.encoder.as_mut() {
                enc.request_keyframe();
            }
            self.last_stats = (Instant::now(), self.stats.snapshot());
            self.sustained.restart();
        }
        false
    }

    fn log_stats_when_due(&mut self) {
        if let Some(metrics) = self.metrics.as_mut() {
            metrics.captured(self.capture.take_journal());
            metrics.tick(self.stats.snapshot(), self.capture.deliveries());
        }
        if self.last_stats.0.elapsed() < STATS_LOG_INTERVAL {
            return;
        }
        let now = self.stats.snapshot();
        log_stats(&self.last_stats.1, &now, self.last_stats.0.elapsed());
        if self.log_gpu_budget
            && let Some(device) = self.capture.d3d_device()
        {
            otomachi_capture_win::log_graphics_budget(&device);
        }
        self.last_stats = (Instant::now(), now);
    }

    /// Tells the dashboard once when the encoder cannot keep up (ADR-031 §7).
    fn report_slow_encoder(&mut self) -> Flow {
        // A benchmark cut may open an encoder and feed it nothing.
        let Some(enc) = self.encoder.as_ref().filter(|_| self.cut.cut.is_none()) else {
            return Flow::Continue;
        };
        let encoded = self.stats.frames_encoded.load(Ordering::Relaxed);
        let Some(rate) = self.sustained.observe(Instant::now(), encoded) else {
            return Flow::Continue;
        };
        let message =
            crate::pipeline::slow_encoder_message(self.config.codec, self.config.fps, rate);
        let backend = enc.backend_name();
        warn!(%backend, fps = self.config.fps, measured = rate, "{message}");
        if send(self.tx, PipelineEvent::Warning(message), self.stop) {
            Flow::Continue
        } else {
            Flow::Stop
        }
    }

    /// Drains the encoder, then stops audio and capture.
    pub(super) fn shut_down(mut self) {
        if let Some(mut enc) = self.encoder.take() {
            self.drain_and_send(&mut enc);
        }
        // Audio ends with the video generation: its thread drains its encoder
        // and sends the last frames before this pipeline is reported done.
        self.audio.stop();
        self.held = None;
        #[cfg(debug_assertions)]
        let debug_device = self.capture.d3d_device();
        if let Err(e) = self.rt.block_on(self.capture.stop()) {
            warn!("capture stop failed: {e}");
        }
        #[cfg(debug_assertions)]
        if std::env::var_os("OTOMACHI_D3D_DEBUG").is_some_and(|v| v == "1") {
            otomachi_capture_win::report_live_graphics(debug_device);
        }
        info!("pipeline stopped");
    }
}

/// Captures and encodes one pipeline generation on the calling thread.
pub(super) fn run_pipeline(
    config: &PipelineConfig,
    tx: &Sink,
    stop: &AtomicBool,
    paused: &AtomicBool,
    stats: &PipelineStats,
) -> Result<(), OtomachiError> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .map_err(|e| OtomachiError::Fatal(format!("pipeline runtime: {e}")))?;

    // 1 ms timer resolution so polling/timeouts can sustain high fps.
    let _timer = HighResTimer::begin();
    let mut capture = WgcCapture::new(config.source.clone());
    capture.set_target_fps(config.fps);
    // ADR-026 step 5: frames stay in VRAM for a hardware MFT. Software or any
    // failure falls back to the CPU path; OTOMACHI_GPU_PATH=0 forces it.
    capture.set_gpu_frames(std::env::var("OTOMACHI_GPU_PATH").map_or(true, |v| v != "0"));
    capture.use_adapter(config.adapter);
    if super::cut::split_gpus() {
        capture.use_power_saving_gpu();
    }
    rt.block_on(capture.start())?;
    if let Some(interval) = super::cut::fixed_delivery() {
        capture.freeze_delivery(interval);
    }
    info!(source = ?config.source, fps = config.fps, "pipeline started");

    let audio = AudioLink::start(config, tx, paused);
    let mut video = VideoLoop::new(config, (tx, stop, paused, stats), rt, capture, audio);
    let result = video.run();
    video.shut_down();
    result
}
