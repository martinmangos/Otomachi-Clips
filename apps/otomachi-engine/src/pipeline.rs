//! Real capture → encode pipeline (M1 + M2).
//!
//! `WgcCapture` → even-size crop → `WinVideoEncoder` → [`PipelineEvent`]s sent to
//! the [`EngineService`](crate::service::EngineService).
//!
//! # Threading and lifecycle
//!
//! The pipeline runs on **one dedicated `std::thread`** (it owns its own
//! current-thread tokio runtime to drive the async `Capture` trait), so it never
//! blocks the main tokio runtime. The thread is started once at engine launch
//! and keeps running while the process lives: `StartReplay`/`StopCapture` only
//! gate whether the service *stores* packets (`is_recording()`). This is the
//! simplest correct option; the cost is that capture+encode keep using
//! CPU/GPU while the engine is in `Ready`. Stopping/joining happens in
//! [`PipelineHandle::stop`] (called on shutdown and on drop).
//!
//! # Pacing and back-pressure
//!
//! * [`FramePacer`] limits the rate to the configured fps (surplus frames are
//!   dropped) and never emits bursts after a stall.
//! * If the source is idle (WGC only delivers frames when the screen changes)
//!   the last frame is re-encoded so the stream stays constant-frame-rate and
//!   keyframes keep arriving every GOP.
//! * Packets go through a bounded channel; if the consumer is slow the thread
//!   waits, and the WGC frame pool drops frames instead of accumulating them.
//! * Resolution change → the encoder is drained and recreated and a new
//!   [`PipelineEvent::Stream`] is sent (the service clears its buffer).
//! * Fatal errors are reported as [`PipelineEvent::Fatal`] (no panics).

use std::sync::Arc;
use std::time::Duration;

use otomachi_common::{CaptureSource, OtomachiError};
use otomachi_encoder::{EncodedAudioPacket, EncodedPacket};
use tokio::sync::Mutex;
use tokio::sync::mpsc::Receiver;

use crate::service::{EngineService, RecoveryRetry};

/// Description of the AAC stream that follows (ADR-012).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioStreamInfo {
    pub sample_rate: u32,
    pub channels: u16,
    /// AudioSpecificConfig of the AAC-LC stream.
    pub audio_specific_config: Vec<u8>,
    /// Target average bitrate in bit/s.
    pub average_bitrate: u32,
}

/// Description of the encoded stream that follows.
#[derive(Debug, Clone)]
pub struct StreamInfo {
    pub width: u32,
    pub height: u32,
    /// Codec of the packets (ADR-021); decides the MP4 sample entry.
    pub codec: otomachi_common::Codec,
    /// Codec config (H.264 SPS/PPS, HEVC VPS/SPS/PPS in Annex-B, or the AV1
    /// sequence header OBU) if the encoder exposes it.
    pub codec_config: Option<Vec<u8>>,
    /// Encoder backend name (e.g. "H264 Encoder MFT").
    pub backend: String,
    /// True when `backend` is a hardware MFT; false means the CPU encoder.
    pub hardware: bool,
    /// GPU the hardware encoder runs on, when known.
    pub adapter: Option<String>,
    /// Frames reach the encoder through the GPU path (no CPU readback).
    pub gpu_path: bool,
    /// Human description of the capture target ("Pantalla 1 — LG", "game.exe — title").
    pub target: Option<String>,
}

/// Decides whether a freshly created encoder may be used (spec §8: never fall
/// back to software silently).
///
/// # Errors
/// A user-facing message when the encoder is software and `allow_software` is false.
pub fn check_encoder_allowed(
    backend: &str,
    hardware: bool,
    allow_software: bool,
) -> Result<(), String> {
    if hardware || allow_software {
        return Ok(());
    }
    Err(format!(
        "No hardware H.264 encoder available (the CPU encoder \"{backend}\" was the only option). \
         Enable allow_software_encoder (or run the engine with --allow-software-encoder) to use the CPU encoder."
    ))
}

/// Messages from the pipeline thread to the engine.
#[derive(Debug)]
pub enum PipelineEvent {
    /// A (new) encoded stream starts. Sent before its first packet.
    Stream(StreamInfo),
    /// One encoded access unit.
    Packet(EncodedPacket),
    /// The AAC stream starts. Sent once per pipeline, before its first `Audio`.
    AudioStream(AudioStreamInfo),
    /// One AAC frame. `pts_ns` is on the video timeline (origin = first frame).
    Audio(EncodedAudioPacket),
    /// A small copy of a recent frame, for the clip's library thumbnail.
    /// Sent about every 2 s, never per frame.
    Thumbnail(crate::thumbnail::Thumbnail),
    /// Non-fatal problem (e.g. the microphone could not be opened). The pipeline
    /// keeps running; the service only shows it in the status.
    Warning(String),
    /// Unrecoverable error; the pipeline thread exits afterwards.
    Fatal(String),
}

/// Parses `monitor:N` or `window:TITLE`.
///
/// # Errors
/// `OtomachiError::Config`-like input problems are reported as `Capture`.
pub fn parse_source(spec: &str) -> Result<CaptureSource, OtomachiError> {
    let (kind, rest) = spec.split_once(':').ok_or_else(|| {
        OtomachiError::Capture(format!(
            "invalid source '{spec}', expected monitor:N or window:TITLE"
        ))
    })?;
    match kind {
        "monitor" => {
            let id: u32 = rest.trim().parse().map_err(|_| {
                OtomachiError::Capture(format!("invalid monitor index '{rest}' in '{spec}'"))
            })?;
            Ok(CaptureSource::Monitor {
                id,
                name: format!("Monitor {id}"),
            })
        }
        "window" if !rest.is_empty() => Ok(CaptureSource::Window {
            name: rest.to_string(),
        }),
        _ => Err(OtomachiError::Capture(format!(
            "invalid source '{spec}', expected monitor:N or window:TITLE"
        ))),
    }
}

/// Source specs that need the OS to resolve (`process:<exe>`, `auto`); both end
/// up as `CaptureSource::Application { pid }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DynamicSource {
    /// Main window of the running process with this executable name.
    Process(String),
    /// Foreground window that covers its whole monitor (the game).
    Auto,
}

/// Parses `process:<exe name>` or `auto`; `None` for any other spec.
#[must_use]
pub fn parse_dynamic_source(spec: &str) -> Option<DynamicSource> {
    let spec = spec.trim();
    if spec.eq_ignore_ascii_case("auto") {
        return Some(DynamicSource::Auto);
    }
    let (kind, rest) = spec.split_once(':')?;
    let exe = rest.trim();
    (kind == "process" && !exe.is_empty()).then(|| DynamicSource::Process(exe.to_string()))
}

static ACTIVE_AUTO: std::sync::Mutex<Option<CaptureSource>> = std::sync::Mutex::new(None);

/// Records what `auto` resolved to when capture last started (`None` for any
/// other source). The `auto` watcher seeds its current target from it.
pub fn set_active_auto(source: Option<CaptureSource>) {
    *ACTIVE_AUTO.lock().unwrap_or_else(|e| e.into_inner()) = source;
}

/// Target `auto` is capturing right now, if the active source is `auto`.
#[must_use]
pub fn active_auto() -> Option<CaptureSource> {
    ACTIVE_AUTO
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Consecutive identical checks before `auto` follows a new target.
pub const AUTO_STABLE_CHECKS: u32 = 2;

/// Decides whether the `auto` watcher restarts capture. `current` is the target
/// being captured, `resolved` what `auto` resolves to now. A different target
/// must win [`AUTO_STABLE_CHECKS`] checks in a row (`pending` keeps the count),
/// and a game whose window still exists is kept when `auto` falls back to the
/// monitor (alt-tab, loss of fullscreen).
pub fn auto_should_switch<T: PartialEq + Clone>(
    current: &T,
    resolved: &T,
    resolved_is_fallback: bool,
    current_alive: bool,
    pending: &mut Option<(T, u32)>,
) -> bool {
    if resolved == current || (resolved_is_fallback && current_alive) {
        *pending = None;
        return false;
    }
    let n = match pending {
        Some((t, n)) if t == resolved => *n + 1,
        _ => 1,
    };
    if n >= AUTO_STABLE_CHECKS {
        *pending = None;
        return true;
    }
    *pending = Some((resolved.clone(), n));
    false
}

/// Crops tightly packed BGRA to even dimensions (H.264/NV12 requirement) by
/// dropping the last odd column/row. Returns `(data, width, height)`; the data
/// is returned untouched (no copy) when the size is already even. A result with
/// a zero dimension has empty data.
#[must_use]
pub fn crop_bgra_to_even(data: Vec<u8>, width: u32, height: u32) -> (Vec<u8>, u32, u32) {
    let (w, h) = (width & !1, height & !1);
    if (w, h) == (width, height) {
        return (data, width, height);
    }
    if w == 0 || h == 0 {
        return (Vec::new(), w, h);
    }
    let (src_row, dst_row) = (width as usize * 4, w as usize * 4);
    let mut out = Vec::with_capacity(dst_row * h as usize);
    for y in 0..h as usize {
        out.extend_from_slice(&data[y * src_row..y * src_row + dst_row]);
    }
    (out, w, h)
}

/// Output size for a source of `width`x`height` (even, from [`crop_bgra_to_even`])
/// under `resolution`: fits inside 1920x1080 / 1280x720 keeping the aspect
/// ratio, with even dimensions, and never upscales (a smaller source stays as is).
#[must_use]
pub fn fit_size(
    width: u32,
    height: u32,
    resolution: otomachi_common::OutputResolution,
) -> (u32, u32) {
    use otomachi_common::OutputResolution as R;
    let (mw, mh) = match resolution {
        R::Native => return (width, height),
        R::P1080 => (1920u64, 1080u64),
        R::P720 => (1280u64, 720u64),
    };
    let (w, h) = (u64::from(width), u64::from(height));
    if w <= mw && h <= mh {
        return (width, height);
    }
    // Nearest even value of `n / d`.
    let even = |n: u64, d: u64| (((n + d) / (2 * d)) * 2).max(2);
    let (ow, oh) = if w * mh >= h * mw {
        (mw, even(h * mw, w).min(mh))
    } else {
        (even(w * mh, h).min(mw), mh)
    };
    (ow as u32, oh as u32)
}

/// Limits a frame stream to a target rate without drift or bursts.
#[derive(Debug, Clone)]
pub struct FramePacer {
    interval_ns: i64,
    next_due_ns: Option<i64>,
    /// The last accepted frame was a repeat: a real frame that shows up a bit
    /// late is still accepted (without moving the grid) instead of dropped.
    after_repeat: bool,
    /// Grid slots passed without any frame (a resync jumped over them).
    skipped_slots: u64,
}

impl FramePacer {
    /// Creates a pacer for `fps` frames per second (0 is treated as 1).
    #[must_use]
    pub fn new(fps: u32) -> Self {
        Self {
            interval_ns: 1_000_000_000 / i64::from(fps.max(1)),
            next_due_ns: None,
            after_repeat: false,
            skipped_slots: 0,
        }
    }

    /// Slots the grid jumped over because no frame arrived for them.
    #[must_use]
    pub const fn skipped_slots(&self) -> u64 {
        self.skipped_slots
    }

    /// Like [`Self::accept`] for a repeat of the last frame (idle source).
    pub fn accept_repeat(&mut self, pts_ns: i64) -> bool {
        let ok = self.accept(pts_ns);
        self.after_repeat = ok;
        ok
    }

    /// Interval between accepted frames in nanoseconds.
    #[must_use]
    pub const fn interval_ns(&self) -> i64 {
        self.interval_ns
    }

    /// Timestamp at which the next frame is due, once the first was accepted.
    #[must_use]
    pub const fn next_due_ns(&self) -> Option<i64> {
        self.next_due_ns
    }

    /// Returns true if a frame with timestamp `pts_ns` should be encoded.
    /// A frame is accepted when it is at most half an interval early.
    pub fn accept(&mut self, pts_ns: i64) -> bool {
        let Some(due) = self.next_due_ns else {
            self.next_due_ns = Some(pts_ns + self.interval_ns);
            return true;
        };
        if pts_ns + self.interval_ns / 2 < due {
            // A real frame right after a repeat is the one the repeat stood in for.
            return std::mem::take(&mut self.after_repeat);
        }
        self.after_repeat = false;
        let next = due + self.interval_ns;
        // If we fell more than one and a half intervals behind, resync instead of
        // bursting. A frame up to half an interval past `next` (delivery latency
        // under WGC jitter) still fills this slot rather than skipping one.
        self.next_due_ns = Some(if pts_ns >= next + self.interval_ns / 2 {
            self.skipped_slots += ((pts_ns - due) / self.interval_ns) as u64;
            pts_ns + self.interval_ns
        } else {
            next
        });
        true
    }
}

/// Snaps real capture times onto a constant-frame-rate grid.
///
/// Every encoded frame gets `pts = slot * 1e9 / fps` (ns) where `slot` is the
/// nearest grid position to its real timestamp, forced to be strictly greater
/// than the previous slot. The stream is therefore CFR: constant 1/fps deltas,
/// with a gap of whole frames only after a real stall. Capture jitter never
/// reaches the encoder or the MP4 `stts` (see ARCHITECTURE.md, "Timestamps").
#[derive(Debug, Clone)]
pub struct CfrClock {
    fps: u32,
    last_slot: Option<i64>,
}

impl CfrClock {
    /// Creates a clock for `fps` frames per second (0 is treated as 1).
    #[must_use]
    pub fn new(fps: u32) -> Self {
        Self {
            fps: fps.max(1),
            last_slot: None,
        }
    }

    /// Exact (rounded) time of grid slot `slot`, in nanoseconds.
    #[must_use]
    pub fn slot_ns(&self, slot: i64) -> i64 {
        let num = i128::from(slot) * 1_000_000_000;
        let fps = i128::from(self.fps);
        i64::try_from((num + fps / 2) / fps).unwrap_or(i64::MAX)
    }

    /// Assigns the next grid timestamp to a frame captured at `raw_ns`.
    /// Returns `(pts_ns, duration_ns)`; the duration is one frame interval.
    pub fn assign(&mut self, raw_ns: i64) -> (i64, i64) {
        let fps = i128::from(self.fps);
        let nearest = (i128::from(raw_ns.max(0)) * fps + 500_000_000) / 1_000_000_000;
        let nearest = i64::try_from(nearest).unwrap_or(i64::MAX);
        let slot = self.last_slot.map_or(nearest, |l| nearest.max(l + 1));
        let duration = self.slot_ns(slot + 1) - self.slot_ns(slot);
        self.last_slot = Some(slot);
        (self.slot_ns(slot), duration)
    }
}

/// Width of one stage-timing bucket, in milliseconds.
const STAGE_BUCKET_MS: f64 = 0.5;
/// 0..100 ms in half-millisecond buckets, plus one bucket for >= 100 ms.
const STAGE_BUCKETS: usize = 200;
const STAGE_SLOTS: usize = STAGE_BUCKETS + 1;

/// Fixed histogram of one pipeline stage's duration. The hot path is a single
/// relaxed atomic increment: no allocation and no locking per frame.
#[derive(Debug)]
pub struct DurationHistogram {
    buckets: [std::sync::atomic::AtomicU64; STAGE_SLOTS],
}

impl Default for DurationHistogram {
    fn default() -> Self {
        Self {
            buckets: std::array::from_fn(|_| std::sync::atomic::AtomicU64::new(0)),
        }
    }
}

impl DurationHistogram {
    /// Adds one sample. Longer durations saturate in the last bucket.
    pub fn record(&self, duration: Duration) {
        let ms = duration.as_secs_f64() * 1000.0;
        let bucket = (ms / STAGE_BUCKET_MS) as usize;
        self.buckets[bucket.min(STAGE_BUCKETS)].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    fn snapshot(&self) -> [u64; STAGE_SLOTS] {
        std::array::from_fn(|i| self.buckets[i].load(std::sync::atomic::Ordering::Relaxed))
    }
}

/// Nearest-rank percentiles of a window, in milliseconds (bucket lower bounds).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StagePercentiles {
    pub p50_ms: f64,
    pub p99_ms: f64,
    pub samples: u64,
}

impl StagePercentiles {
    fn from_counts(counts: &[u64; STAGE_SLOTS]) -> Self {
        let samples = counts.iter().sum();
        let percentile = |q: f64| -> f64 {
            if samples == 0 {
                return 0.0;
            }
            let target = (q * samples as f64).ceil() as u64;
            let mut seen = 0;
            for (i, &n) in counts.iter().enumerate() {
                seen += n;
                if seen >= target {
                    return i as f64 * STAGE_BUCKET_MS;
                }
            }
            STAGE_BUCKETS as f64 * STAGE_BUCKET_MS
        };
        Self {
            p50_ms: percentile(0.5),
            p99_ms: percentile(0.99),
            samples,
        }
    }
}

/// Percentiles of `wait`, `copy` and `encode` for one stats window.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StageStats {
    pub wait: StagePercentiles,
    pub copy: StagePercentiles,
    pub encode: StagePercentiles,
}

#[derive(Debug)]
struct StageWindow {
    wait: [u64; STAGE_SLOTS],
    copy: [u64; STAGE_SLOTS],
    encode: [u64; STAGE_SLOTS],
}

impl Default for StageWindow {
    fn default() -> Self {
        Self {
            wait: [0; STAGE_SLOTS],
            copy: [0; STAGE_SLOTS],
            encode: [0; STAGE_SLOTS],
        }
    }
}

/// The three stage histograms plus the previous 60 s window. Cumulative bucket
/// counts are never cleared (they are atomics shared with other threads); each
/// window is the difference between two snapshots.
#[derive(Debug, Default)]
pub struct StageTimings {
    pub wait: DurationHistogram,
    pub copy: DurationHistogram,
    pub encode: DurationHistogram,
    last: std::sync::Mutex<StageWindow>,
}

impl StageTimings {
    /// Percentiles for the samples added since the previous call.
    pub fn window(&self) -> StageStats {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let (wait, copy, encode) = (
            self.wait.snapshot(),
            self.copy.snapshot(),
            self.encode.snapshot(),
        );
        let delta = |now: &[u64; STAGE_SLOTS], before: &[u64; STAGE_SLOTS]| {
            std::array::from_fn(|i| now[i].saturating_sub(before[i]))
        };
        let stats = StageStats {
            wait: StagePercentiles::from_counts(&delta(&wait, &last.wait)),
            copy: StagePercentiles::from_counts(&delta(&copy, &last.copy)),
            encode: StagePercentiles::from_counts(&delta(&encode, &last.encode)),
        };
        *last = StageWindow { wait, copy, encode };
        stats
    }

    /// Discards samples recorded before a pause (the next window starts fresh).
    pub fn reset_window(&self) {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        *last = StageWindow {
            wait: self.wait.snapshot(),
            copy: self.copy.snapshot(),
            encode: self.encode.snapshot(),
        };
    }
}

/// Counters updated by the pipeline thread.
#[derive(Debug, Default)]
pub struct PipelineStats {
    /// Frames delivered by the capture source.
    pub frames_captured: std::sync::atomic::AtomicU64,
    /// Frames discarded by the pacer (above target fps).
    pub frames_dropped: std::sync::atomic::AtomicU64,
    /// Frames fed to the encoder (including repeats).
    pub frames_encoded: std::sync::atomic::AtomicU64,
    /// Of `frames_encoded`, how many were repeats of the last frame (idle source).
    pub frames_repeated: std::sync::atomic::AtomicU64,
    /// Encode calls slower than two frame intervals.
    pub slow_encodes: std::sync::atomic::AtomicU64,
    /// Grid slots that got no frame at all (real stalls, not repeats).
    pub skipped_slots: std::sync::atomic::AtomicU64,
    /// Packets produced by the encoder.
    pub packets: std::sync::atomic::AtomicU64,
    /// Bytes produced by the encoder.
    pub bytes: std::sync::atomic::AtomicU64,
    /// Per-stage durations (log only; never sent over IPC).
    pub timings: StageTimings,
}

/// Plain snapshot of [`PipelineStats`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatsSnapshot {
    pub frames_captured: u64,
    pub frames_dropped: u64,
    pub frames_encoded: u64,
    pub frames_repeated: u64,
    pub slow_encodes: u64,
    pub skipped_slots: u64,
    pub packets: u64,
    pub bytes: u64,
}

impl PipelineStats {
    /// Reads all counters.
    #[must_use]
    pub fn snapshot(&self) -> StatsSnapshot {
        use std::sync::atomic::Ordering::Relaxed;
        StatsSnapshot {
            frames_captured: self.frames_captured.load(Relaxed),
            frames_dropped: self.frames_dropped.load(Relaxed),
            frames_encoded: self.frames_encoded.load(Relaxed),
            frames_repeated: self.frames_repeated.load(Relaxed),
            slow_encodes: self.slow_encodes.load(Relaxed),
            skipped_slots: self.skipped_slots.load(Relaxed),
            packets: self.packets.load(Relaxed),
            bytes: self.bytes.load(Relaxed),
        }
    }
}

/// How often the capturing pipeline logs its frame counters.
const STATS_LOG_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether to ask Windows for GPU/CPU priority (`OTOMACHI_GPU_PRIORITY`, on by
/// default; `"0"` disables it, like `OTOMACHI_GPU_PATH`).
#[must_use]
pub fn gpu_priority_enabled() -> bool {
    std::env::var("OTOMACHI_GPU_PRIORITY").map_or(true, |v| v != "0")
}

/// Per-second rates between two snapshots: real frames from the source,
/// repeats, pacer drops and slow encodes (evidence for performance work).
fn stats_rates(prev: &StatsSnapshot, now: &StatsSnapshot, secs: f64) -> [f64; 6] {
    let rate = |a: u64, b: u64| (b.saturating_sub(a)) as f64 / secs.max(f64::EPSILON);
    [
        rate(prev.frames_captured, now.frames_captured),
        rate(prev.frames_encoded, now.frames_encoded),
        rate(prev.frames_repeated, now.frames_repeated),
        rate(prev.frames_dropped, now.frames_dropped),
        rate(prev.slow_encodes, now.slow_encodes),
        rate(prev.skipped_slots, now.skipped_slots),
    ]
}

#[cfg(windows)]
fn log_stats(
    prev: &StatsSnapshot,
    now: &StatsSnapshot,
    elapsed: std::time::Duration,
    timings: &StageTimings,
) {
    let secs = elapsed.as_secs_f64();
    let [captured, encoded, repeated, dropped, slow, skipped] = stats_rates(prev, now, secs);
    let kbps = now.bytes.saturating_sub(prev.bytes) as f64 * 8.0 / 1000.0 / secs.max(f64::EPSILON);
    let stages = timings.window();
    tracing::info!(
        captured_fps = format!("{captured:.1}"),
        encoded_fps = format!("{encoded:.1}"),
        repeated_fps = format!("{repeated:.1}"),
        dropped_fps = format!("{dropped:.1}"),
        slow_encodes_per_s = format!("{slow:.2}"),
        skipped_slots_per_s = format!("{skipped:.2}"),
        kbps = format!("{kbps:.0}"),
        wait_p50_ms = format!("{:.2}", stages.wait.p50_ms),
        wait_p99_ms = format!("{:.2}", stages.wait.p99_ms),
        copy_p50_ms = format!("{:.2}", stages.copy.p50_ms),
        copy_p99_ms = format!("{:.2}", stages.copy.p99_ms),
        encode_p50_ms = format!("{:.2}", stages.encode.p50_ms),
        encode_p99_ms = format!("{:.2}", stages.encode.p99_ms),
        "pipeline stats"
    );
}

/// Pipeline parameters.
#[derive(Debug, Clone)]
pub struct PipelineConfig {
    pub source: CaptureSource,
    pub fps: u32,
    pub bitrate_kbps: u32,
    /// Capture system audio (WASAPI loopback) next to the video.
    pub audio: bool,
    /// Capture the microphone and mix it into the audio track (ADR-023).
    pub mic_enabled: bool,
    /// Microphone endpoint id; `None` = default capture device.
    pub mic_device_id: Option<String>,
    /// Output resolution cap (ADR-023).
    pub output_resolution: otomachi_common::OutputResolution,
    /// Accept the CPU H.264 encoder when no hardware encoder works.
    pub allow_software_encoder: bool,
    /// Video codec (ADR-021). Only H.264 has a CPU fallback.
    pub codec: otomachi_common::Codec,
    /// Selected encoder: `"auto"` or an `EncoderId` (ADR-026).
    pub encoder: String,
    /// `quality_preset` name; picks the NVENC SDK preset (ADR-030).
    pub quality_preset: String,
}

/// What a configured encoder id resolves to on this PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncoderPlan {
    Auto,
    Software,
    /// Hardware MFT on the adapter with this packed LUID.
    Hardware {
        luid: u64,
    },
}

/// Resolves `id` against the ids found on this PC. A missing encoder (GPU
/// removed, driver changed) falls back to auto and says so in the warning.
#[must_use]
pub fn plan_encoder(id: &str, available: &[String]) -> (EncoderPlan, Option<String>) {
    let Some(parsed) = otomachi_common::EncoderId::parse(id) else {
        return (EncoderPlan::Auto, None);
    };
    if !available.iter().any(|a| a == id) {
        // The adapter LUID changes across reboots/driver updates: a single
        // hardware encoder with the same vendor and codec is the same GPU.
        if parsed.luid.is_some() {
            let mut same = available
                .iter()
                .filter_map(|a| otomachi_common::EncoderId::parse(a))
                .filter(|a| {
                    a.luid.is_some() && a.vendor == parsed.vendor && a.codec == parsed.codec
                });
            if let (Some(only), None) = (same.next(), same.next()) {
                tracing::info!(
                    wanted = id,
                    "encoder LUID changed; using the same GPU's new id"
                );
                return (
                    EncoderPlan::Hardware {
                        luid: only.luid.unwrap(),
                    },
                    None,
                );
            }
        }
        return (
            EncoderPlan::Auto,
            Some(format!(
                "The selected video encoder ({id}) is not available; using automatic selection."
            )),
        );
    }
    match parsed.luid {
        Some(luid) => (EncoderPlan::Hardware { luid }, None),
        None => (EncoderPlan::Software, None),
    }
}

/// A chosen (non-auto) encoder that failed to start must not stop recording:
/// returns the warning to show when the session should retry with automatic
/// selection. The saved choice is untouched, so it is tried again next start.
#[must_use]
pub fn auto_fallback_warning(encoder: &str, err: &OtomachiError) -> Option<String> {
    if encoder == "auto" || !matches!(err, OtomachiError::Unsupported(_)) {
        return None;
    }
    let who = if encoder.starts_with("nvenc:") {
        "NVENC por Media Foundation".to_string()
    } else {
        "El codificador elegido".to_string()
    };
    Some(format!(
        "{who} no disponible en este equipo ({err}); usando Automático."
    ))
}

/// Longest the thread waits for a fresh frame before repeating the last one.
#[must_use]
pub fn repeat_timeout(fps: u32) -> Duration {
    let interval = Duration::from_nanos(1_000_000_000 / u64::from(fps.max(1)));
    (interval * 3 / 2).max(Duration::from_millis(5))
}

/// How long past a slot's due time the thread waits for a real frame before
/// repeating the last one: half an interval, but at least 1.5 display refresh
/// periods (WGC delivers on vblanks, with jitter of about one) (ADR-027).
#[must_use]
pub fn repeat_slack_ns(interval_ns: i64, refresh_hz: f64) -> i64 {
    let refresh_ns = (1e9 / refresh_hz.max(1.0)) as i64;
    (interval_ns / 2).max(refresh_ns * 3 / 2)
}

/// A [`PipelineEvent`] tagged with the generation of the pipeline that produced
/// it. Each restart bumps the generation, so events still queued from a
/// replaced pipeline can be recognised and dropped.
pub type TaggedEvent = (u64, PipelineEvent);

/// Owner of the running capture pipeline, as seen by the engine service.
///
/// Implementations must validate the new source *before* stopping the current
/// pipeline, so a bad source leaves the running capture untouched.
pub trait CaptureRunner: Send {
    /// Replaces the running pipeline with one for `source_id`.
    ///
    /// # Errors
    /// Returns an error (and keeps the current pipeline) if the source is
    /// invalid or unavailable.
    fn restart(
        &mut self,
        source_id: &str,
        fps: u32,
        bitrate_kbps: u32,
        codec: otomachi_common::Codec,
    ) -> Result<(), OtomachiError>;

    /// Generation of the current pipeline (0 before the first start).
    fn generation(&self) -> u64;

    /// Stops the current pipeline, if any, and waits for it to finish.
    fn stop(&mut self);

    /// Pauses capture and encoding without stopping the pipeline thread.
    fn pause(&mut self) {}

    /// Resumes capture and encoding after a pause.
    fn resume(&mut self) {}

    /// True when capture and encoding are currently paused.
    fn is_paused(&self) -> bool {
        false
    }

    /// Enables or disables system audio for the pipelines started after this call.
    fn set_audio(&mut self, _enabled: bool) {}

    /// Microphone settings for the pipelines started after this call
    /// (`device_id` `None` = default capture device).
    fn set_mic(&mut self, _enabled: bool, _device_id: Option<String>) {}

    /// Output resolution for the pipelines started after this call.
    fn set_resolution(&mut self, _resolution: otomachi_common::OutputResolution) {}

    /// Selected encoder (`"auto"` or an `EncoderId`) for the pipelines started after this call.
    fn set_encoder(&mut self, _id: &str) {}

    /// Quality preset name (picks the NVENC SDK preset) for the pipelines started after this call.
    fn set_quality_preset(&mut self, _preset: &str) {}
}

/// Feeds tagged pipeline events into the service until the channel closes.
///
/// Events whose generation no longer matches the runner's current generation
/// are discarded. The check happens under the service lock, so an event can
/// never be applied after a restart has completed.
pub async fn forward_events(mut rx: Receiver<TaggedEvent>, service: Arc<Mutex<EngineService>>) {
    while let Some((generation, event)) = rx.recv().await {
        let mut guard = service.lock().await;
        if guard.capture_generation() != generation {
            continue;
        }
        if let Some(retry) = guard.handle_pipeline_event(event) {
            drop(guard);
            spawn_recovery(Arc::clone(&service), retry);
        }
    }
}

/// Sleeps (without the service lock) and then runs the recovery attempt,
/// following up while restarts keep failing. See ADR-020.
pub fn spawn_recovery(service: Arc<Mutex<EngineService>>, mut retry: RecoveryRetry) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(retry.delay).await;
            let next = service.lock().await.retry_recovery(retry.token);
            match next {
                Some(n) => retry = n,
                None => break,
            }
        }
    });
}

#[cfg(windows)]
pub use win::{
    PipelineHandle, PipelineRunner, real_sources, resolve_source, spawn_pipeline, watch_auto_source,
};

#[cfg(windows)]
mod win {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use otomachi_capture::{Capture, CapturedFrame};
    use otomachi_capture_win::{HighResTimer, WgcCapture, enumerate_monitors, enumerate_windows};
    use otomachi_common::{CaptureSource, OtomachiError};
    use otomachi_encoder_win::{
        EncoderChoice, EncoderSettings, WinVideoEncoder, list_video_encoders, nvenc_preset_for,
    };
    use otomachi_ipc::{CaptureSourceInfo, SourceKind};
    use tokio::sync::mpsc::Sender;
    use tracing::{error, info, warn};

    use super::{
        CaptureRunner, CfrClock, DynamicSource, EncoderPlan, FramePacer, PipelineConfig,
        PipelineEvent, PipelineStats, StreamInfo, TaggedEvent, check_encoder_allowed,
        crop_bgra_to_even, fit_size, parse_dynamic_source, parse_source, plan_encoder,
        repeat_timeout,
    };

    /// GPU/CPU priority requests for the pipeline thread, behind
    /// `OTOMACHI_GPU_PRIORITY`. The capture device's `SetGPUThreadPriority(7)`
    /// is applied in `otomachi-capture-win` when the device is created.
    mod priority {
        // Win32 priority APIs are COM-free but unsafe; each call has a SAFETY note.
        #![allow(unsafe_code)]

        use tracing::{info, warn};
        use windows::Wdk::Graphics::Direct3D::{
            D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH, D3DKMTSetProcessSchedulingPriorityClass,
        };
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::Threading::{
            AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, GetCurrentProcess,
        };
        use windows::core::w;

        /// MMCSS task that gives capture threads a steadier CPU schedule (OBS).
        const MMCSS_TASK: windows::core::PCWSTR = w!("Capture");

        /// Holds the MMCSS registration until the pipeline thread exits.
        #[must_use]
        pub(super) struct PipelinePriority {
            mmcss: Option<HANDLE>,
        }

        impl PipelinePriority {
            /// Applies the process GPU scheduling priority (HIGH, never
            /// REALTIME) and the MMCSS class. Every failure is non-fatal.
            pub(super) fn acquire() -> Self {
                if !super::super::gpu_priority_enabled() {
                    info!("GPU/CPU priority disabled (OTOMACHI_GPU_PRIORITY=0)");
                    return Self { mmcss: None };
                }
                // SAFETY: `GetCurrentProcess` is a valid process handle for this call.
                let status = unsafe {
                    D3DKMTSetProcessSchedulingPriorityClass(
                        GetCurrentProcess(),
                        D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH,
                    )
                };
                if status.0 >= 0 {
                    info!("process GPU scheduling priority set to HIGH");
                } else {
                    warn!(
                        ntstatus = format_args!("{:#x}", status.0 as u32),
                        "could not set process GPU scheduling priority (HIGH); continuing"
                    );
                }
                let mut task_index = 0u32;
                // SAFETY: `MMCSS_TASK` is a null-terminated wide string and
                // `task_index` is a valid out-pointer used for this call only.
                let handle =
                    unsafe { AvSetMmThreadCharacteristicsW(MMCSS_TASK, &mut task_index) }.ok();
                let mmcss = if let Some(handle) = handle {
                    info!(
                        task = "Capture",
                        task_index, "MMCSS Capture class set on the pipeline thread"
                    );
                    Some(handle)
                } else {
                    warn!("could not set MMCSS 'Capture' class; continuing");
                    None
                };
                Self { mmcss }
            }
        }

        impl Drop for PipelinePriority {
            fn drop(&mut self) {
                if let Some(handle) = self.mmcss.take() {
                    // SAFETY: `handle` came from AvSetMmThreadCharacteristicsW
                    // on this thread and has not been reverted yet.
                    if let Err(e) = unsafe { AvRevertMmThreadCharacteristics(handle) } {
                        warn!(error = %e, "could not revert MMCSS Capture class");
                    }
                }
            }
        }
    }

    /// Real monitors and windows as IPC `CaptureSourceInfo` (`monitor:N` / `process:<exe>`).
    ///
    /// # Errors
    /// Propagates enumeration failures.
    pub fn real_sources() -> Result<Vec<CaptureSourceInfo>, OtomachiError> {
        let mut out = Vec::new();
        for m in enumerate_monitors()? {
            out.push(CaptureSourceInfo {
                id: format!("monitor:{}", m.id),
                name: m.label(),
                kind: SourceKind::Monitor,
                resolution: Some((m.width, m.height)),
            });
        }
        // One entry per executable: the id is the `process:<exe>` spec (re-resolved
        // on every restart), never a pid or HWND.
        let mut seen = std::collections::HashSet::new();
        for w in enumerate_windows()? {
            let Some(exe) = otomachi_capture_win::exe_name_of_pid(w.pid) else {
                continue;
            };
            if !seen.insert(exe.to_lowercase()) {
                continue;
            }
            out.push(CaptureSourceInfo {
                id: format!("process:{exe}"),
                name: format!("Ventana: {} ({exe})", w.title),
                kind: SourceKind::Window,
                resolution: None,
            });
        }
        Ok(out)
    }

    /// Capture target for the status line: monitor label, or `exe — window title`.
    fn describe_target(source: &CaptureSource) -> Option<String> {
        match source {
            CaptureSource::Monitor { id, .. } => enumerate_monitors()
                .ok()?
                .into_iter()
                .find(|m| m.id == *id)
                .map(|m| m.title()),
            CaptureSource::Application { pid } => {
                let exe = otomachi_capture_win::exe_name_of_pid(*pid)?;
                let title = enumerate_windows()
                    .ok()?
                    .into_iter()
                    .find(|w| w.pid == *pid)
                    .map(|w| w.title);
                Some(title.map_or(exe.clone(), |t| format!("{exe} — {t}")))
            }
            CaptureSource::Window { name } => Some(name.clone()),
        }
    }

    /// GPU a hardware encoder runs on, looked up in the MFT list by backend name
    /// (and by LUID when the user picked one).
    fn encoder_adapter(
        codec: otomachi_common::Codec,
        backend: &str,
        hardware: bool,
        choice: EncoderChoice,
    ) -> Option<String> {
        if !hardware {
            return None;
        }
        list_video_encoders(codec)
            .ok()?
            .into_iter()
            .filter(|e| e.hardware && e.name == backend)
            .find(|e| match choice {
                EncoderChoice::Hardware { luid } => {
                    e.adapter_luid == Some(luid) || e.aliases.contains(&luid)
                }
                _ => true,
            })
            .and_then(|e| e.adapter_name)
    }

    /// Resolves a [`DynamicSource`] to `Application { pid }`. `Auto` without a
    /// fullscreen foreground window falls back to the primary monitor.
    ///
    /// # Errors
    /// `process:` without a running capturable process, or enumeration failures.
    pub fn resolve_dynamic(source: &DynamicSource) -> Result<CaptureSource, OtomachiError> {
        match source {
            DynamicSource::Process(exe) => Ok(CaptureSource::Application {
                pid: otomachi_capture_win::pid_of_exe(exe)?,
            }),
            DynamicSource::Auto => {
                if let Some(pid) = otomachi_capture_win::foreground_fullscreen_pid() {
                    info!(
                        pid,
                        "auto source: capturing the fullscreen foreground window"
                    );
                    return Ok(CaptureSource::Application { pid });
                }
                let monitors = enumerate_monitors()?;
                let m = monitors
                    .iter()
                    .find(|m| m.primary)
                    .or_else(|| monitors.first())
                    .ok_or_else(|| OtomachiError::Device("no monitors".into()))?;
                info!("auto source: no fullscreen foreground window, using the primary monitor");
                Ok(CaptureSource::Monitor {
                    id: m.id,
                    name: m.name.clone(),
                })
            }
        }
    }

    /// While the configured source is `auto`, re-resolves it every 2 s and
    /// restarts capture (through `set_source`, config keeps `auto`) when the
    /// game appears or goes away. See [`super::auto_should_switch`].
    pub async fn watch_auto_source(
        service: std::sync::Arc<tokio::sync::Mutex<crate::service::EngineService>>,
    ) {
        use otomachi_common::EngineState;
        let mut current: Option<CaptureSource> = None;
        let mut pending = None;
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let mut guard = service.lock().await;
            let is_auto = parse_dynamic_source(&guard.config().capture_source_id)
                == Some(DynamicSource::Auto);
            if !is_auto {
                current = None;
                pending = None;
                continue;
            }
            if !matches!(guard.state(), EngineState::Ready | EngineState::Capturing) {
                continue;
            }
            let Ok(resolved) = resolve_dynamic(&DynamicSource::Auto) else {
                continue;
            };
            // Seeded from what capture actually started with, so a game that
            // appeared right after the start is still noticed.
            let Some(cur) = current.clone().or_else(super::active_auto) else {
                continue;
            };
            current = Some(cur.clone());
            let alive = match &cur {
                CaptureSource::Application { pid } => enumerate_windows()
                    .map(|ws| ws.iter().any(|w| w.pid == *pid))
                    .unwrap_or(true),
                _ => true,
            };
            let fallback = matches!(resolved, CaptureSource::Monitor { .. });
            if super::auto_should_switch(&cur, &resolved, fallback, alive, &mut pending) {
                info!(from = ?cur, to = ?resolved, "auto source: target changed, restarting capture");
                match guard.set_source("auto") {
                    Ok(()) => current = Some(resolved),
                    Err(err) => warn!("auto source: restart failed: {err}"),
                }
            }
        }
    }

    /// Resolves `window:<HWND>` (as listed by `GetSources`) to the window title
    /// that `WgcCapture` looks up. Other sources are returned unchanged.
    ///
    /// # Errors
    /// Propagates window enumeration failures.
    pub fn resolve_source(source: CaptureSource) -> Result<CaptureSource, OtomachiError> {
        if let CaptureSource::Window { name } = &source {
            if let Ok(hwnd) = name.parse::<isize>() {
                if let Some(w) = enumerate_windows()?.into_iter().find(|w| w.hwnd == hwnd) {
                    return Ok(CaptureSource::Window { name: w.title });
                }
            }
        }
        Ok(source)
    }

    /// Handle to the running pipeline thread.
    pub struct PipelineHandle {
        stop: Arc<AtomicBool>,
        paused: Arc<AtomicBool>,
        stats: Arc<PipelineStats>,
        join: Option<JoinHandle<()>>,
    }

    impl PipelineHandle {
        /// Live counters.
        #[must_use]
        pub fn stats(&self) -> Arc<PipelineStats> {
            Arc::clone(&self.stats)
        }

        /// Pauses frame capture and encoding.
        pub fn pause(&self) {
            self.paused.store(true, Ordering::SeqCst);
        }

        /// Resumes frame capture and encoding.
        pub fn resume(&self) {
            self.paused.store(false, Ordering::SeqCst);
        }

        /// Whether capture is currently paused.
        pub fn is_paused(&self) -> bool {
            self.paused.load(Ordering::SeqCst)
        }

        /// Signals the thread to stop and joins it (idempotent).
        pub fn stop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(join) = self.join.take() {
                if join.join().is_err() {
                    error!("pipeline thread panicked");
                }
            }
        }
    }

    impl Drop for PipelineHandle {
        fn drop(&mut self) {
            self.stop();
        }
    }

    /// Output channel of one pipeline generation.
    #[derive(Clone)]
    struct Sink {
        sender: Sender<TaggedEvent>,
        generation: u64,
    }

    /// Starts the pipeline thread (unpaused by default). Failures during
    /// startup or later are reported through `tx` as [`PipelineEvent::Fatal`],
    /// tagged with `generation`.
    #[must_use]
    pub fn spawn_pipeline(
        config: PipelineConfig,
        tx: Sender<TaggedEvent>,
        generation: u64,
    ) -> PipelineHandle {
        spawn_pipeline_with_paused(config, tx, generation, Arc::new(AtomicBool::new(false)))
    }

    /// Starts the pipeline thread with an explicit `paused` flag.
    #[must_use]
    pub fn spawn_pipeline_with_paused(
        config: PipelineConfig,
        tx: Sender<TaggedEvent>,
        generation: u64,
        paused: Arc<AtomicBool>,
    ) -> PipelineHandle {
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(PipelineStats::default());
        let (t_stop, t_paused, t_stats) =
            (Arc::clone(&stop), Arc::clone(&paused), Arc::clone(&stats));
        let sink = Sink {
            sender: tx,
            generation,
        };
        let join = std::thread::Builder::new()
            .name("otomachi-pipeline".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let first = run(&config, &sink, &t_stop, &t_paused, &t_stats);
                    match first {
                        Err(e) => match super::auto_fallback_warning(&config.encoder, &e) {
                            Some(message) => {
                                warn!("{message}");
                                let _ = send(&sink, PipelineEvent::Warning(message), &t_stop);
                                let auto = PipelineConfig {
                                    encoder: "auto".into(),
                                    ..config.clone()
                                };
                                run(&auto, &sink, &t_stop, &t_paused, &t_stats)
                            }
                            None => Err(e),
                        },
                        ok => ok,
                    }
                }));
                let failure = match outcome {
                    Ok(Ok(())) => None,
                    Ok(Err(err)) => Some(err.to_string()),
                    Err(_) => Some("pipeline thread panicked".to_string()),
                };
                if let Some(message) = failure {
                    error!("pipeline failed: {message}");
                    let _ = send(&sink, PipelineEvent::Fatal(message), &t_stop);
                }
            })
            .map_err(|e| error!("failed to spawn pipeline thread: {e}"))
            .ok();
        PipelineHandle {
            stop,
            paused,
            stats,
            join,
        }
    }

    /// Sends an event, waiting while the channel is full but giving up when
    /// stopping or when the receiver is gone. Returns false if not delivered.
    fn send(tx: &Sink, event: PipelineEvent, stop: &AtomicBool) -> bool {
        use tokio::sync::mpsc::error::TrySendError;
        let mut item = (tx.generation, event);
        loop {
            match tx.sender.try_send(item) {
                Ok(()) => return true,
                Err(TrySendError::Closed(_)) => return false,
                Err(TrySendError::Full(e)) => {
                    if stop.load(Ordering::SeqCst) {
                        return false;
                    }
                    item = e;
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        }
    }

    /// Real monitor/window source for `spec`, checked to exist right now.
    ///
    /// Runs before any running pipeline is stopped, so a bad source is reported
    /// without interrupting the current capture.
    fn validate_source(spec: &str) -> Result<CaptureSource, OtomachiError> {
        let dynamic = parse_dynamic_source(spec);
        let source = match &dynamic {
            Some(d) => resolve_dynamic(d)?,
            None => resolve_source(parse_source(spec)?)?,
        };
        super::set_active_auto((dynamic == Some(DynamicSource::Auto)).then(|| source.clone()));
        let found = match &source {
            CaptureSource::Monitor { id, .. } => enumerate_monitors()?.iter().any(|m| m.id == *id),
            CaptureSource::Window { name } => {
                // Same matching rule as `WgcCapture`: exact title, then substring.
                let lower = name.to_lowercase();
                enumerate_windows()?
                    .iter()
                    .any(|w| w.title == *name || w.title.to_lowercase().contains(&lower))
            }
            // Resolved from a live window just now; WgcCapture re-checks on start.
            CaptureSource::Application { .. } => true,
        };
        if !found {
            return Err(OtomachiError::Capture(format!(
                "capture source not found: {spec}"
            )));
        }
        Ok(source)
    }

    /// [`CaptureRunner`] that drives the WGC + Media Foundation pipeline thread.
    pub struct PipelineRunner {
        tx: Sender<TaggedEvent>,
        generation: u64,
        current: Option<PipelineHandle>,
        audio: bool,
        mic_enabled: bool,
        mic_device_id: Option<String>,
        output_resolution: otomachi_common::OutputResolution,
        allow_software_encoder: bool,
        encoder: String,
        quality_preset: String,
        paused: Arc<AtomicBool>,
    }

    impl PipelineRunner {
        /// Creates a runner that sends tagged events to `tx`. Nothing runs until
        /// the first [`CaptureRunner::restart`]. Audio is captured by default.
        #[must_use]
        pub fn new(tx: Sender<TaggedEvent>) -> Self {
            Self {
                tx,
                generation: 0,
                current: None,
                audio: true,
                mic_enabled: false,
                mic_device_id: None,
                output_resolution: otomachi_common::OutputResolution::Native,
                allow_software_encoder: false,
                encoder: "auto".to_string(),
                quality_preset: "equilibrado".to_string(),
                paused: Arc::new(AtomicBool::new(false)),
            }
        }

        /// Allows the CPU H.264 encoder for the pipelines started later.
        #[must_use]
        pub fn with_allow_software_encoder(mut self, allow: bool) -> Self {
            self.allow_software_encoder = allow;
            self
        }

        /// Enables or disables system audio for the pipelines started later.
        #[must_use]
        pub fn with_audio(mut self, enabled: bool) -> Self {
            self.audio = enabled;
            self
        }
    }

    impl CaptureRunner for PipelineRunner {
        fn restart(
            &mut self,
            source_id: &str,
            fps: u32,
            bitrate_kbps: u32,
            codec: otomachi_common::Codec,
        ) -> Result<(), OtomachiError> {
            let source = validate_source(source_id)?;
            if let Some(mut old) = self.current.take() {
                old.stop();
            }
            self.generation += 1;
            self.current = Some(spawn_pipeline_with_paused(
                PipelineConfig {
                    source,
                    fps,
                    bitrate_kbps,
                    audio: self.audio,
                    mic_enabled: self.mic_enabled,
                    mic_device_id: self.mic_device_id.clone(),
                    output_resolution: self.output_resolution,
                    allow_software_encoder: self.allow_software_encoder,
                    codec,
                    encoder: self.encoder.clone(),
                    quality_preset: self.quality_preset.clone(),
                },
                self.tx.clone(),
                self.generation,
                Arc::clone(&self.paused),
            ));
            info!(
                generation = self.generation,
                source = source_id,
                fps,
                bitrate_kbps,
                codec = codec.as_str(),
                paused = self.paused.load(Ordering::SeqCst),
                "capture pipeline started"
            );
            Ok(())
        }

        fn generation(&self) -> u64 {
            self.generation
        }

        fn stop(&mut self) {
            if let Some(mut handle) = self.current.take() {
                handle.stop();
            }
        }

        fn pause(&mut self) {
            self.paused.store(true, Ordering::SeqCst);
            if let Some(handle) = self.current.as_mut() {
                handle.pause();
            }
        }

        fn resume(&mut self) {
            self.paused.store(false, Ordering::SeqCst);
            if let Some(handle) = self.current.as_mut() {
                handle.resume();
            }
        }

        fn is_paused(&self) -> bool {
            self.paused.load(Ordering::SeqCst)
        }

        fn set_audio(&mut self, enabled: bool) {
            self.audio = enabled;
        }

        fn set_mic(&mut self, enabled: bool, device_id: Option<String>) {
            self.mic_enabled = enabled;
            self.mic_device_id = device_id;
        }

        fn set_resolution(&mut self, resolution: otomachi_common::OutputResolution) {
            self.output_resolution = resolution;
        }

        fn set_encoder(&mut self, id: &str) {
            self.encoder = id.to_string();
        }

        fn set_quality_preset(&mut self, preset: &str) {
            self.quality_preset = preset.to_string();
        }
    }

    struct Held {
        frame: CapturedFrame,
        /// Size of `frame.data` (even-cropped capture).
        width: u32,
        height: u32,
        /// Encoded size (`fit_size`): the scaler runs inside the NV12 conversion.
        out_width: u32,
        out_height: u32,
    }

    const GPU_RETRY_FIRST: Duration = Duration::from_secs(30);
    const GPU_RETRY_MAX: Duration = Duration::from_secs(300);
    const GPU_RETRY_ATTEMPTS: u32 = 5;
    const GPU_RETRY_HEALTHY: Duration = Duration::from_secs(60);

    /// Backoff state for restoring the GPU frame path after a transient
    /// `encode_gpu` failure. Pure: callers pass the `Instant`s, no COM or sleeps.
    #[derive(Debug)]
    pub(super) struct GpuRetry {
        next_at: Option<Instant>,
        backoff: Duration,
        attempts: u32,
        exhausted: bool,
        healthy_since: Option<Instant>,
    }

    impl GpuRetry {
        pub(super) fn new() -> Self {
            Self {
                next_at: None,
                backoff: GPU_RETRY_FIRST,
                attempts: 0,
                exhausted: false,
                healthy_since: None,
            }
        }

        /// Schedules the next retry. Returns true only on the failure that
        /// exhausts the budget, so the caller can warn once.
        pub(super) fn on_failure(&mut self, now: Instant) -> bool {
            if self.exhausted {
                return false;
            }
            if self.attempts >= GPU_RETRY_ATTEMPTS {
                self.exhausted = true;
                self.next_at = None;
                self.healthy_since = None;
                return true;
            }
            self.next_at = Some(now + self.backoff);
            self.backoff = (self.backoff * 2).min(GPU_RETRY_MAX);
            self.attempts += 1;
            self.healthy_since = None;
            false
        }

        pub(super) fn due(&self, now: Instant) -> bool {
            self.next_at.is_some_and(|at| now >= at)
        }

        /// Consumes a due retry so it is not attempted twice.
        pub(super) fn take_due(&mut self, now: Instant) -> bool {
            let due = self.due(now);
            if due {
                self.next_at = None;
            }
            due
        }

        /// Resets the budget after 60 s of healthy GPU encoding.
        pub(super) fn on_healthy(&mut self, now: Instant) {
            if self.exhausted {
                return;
            }
            match self.healthy_since {
                None => self.healthy_since = Some(now),
                Some(since) if now >= since + GPU_RETRY_HEALTHY => {
                    self.attempts = 0;
                    self.backoff = GPU_RETRY_FIRST;
                    self.healthy_since = None;
                    self.next_at = None;
                }
                Some(_) => {}
            }
        }

        /// The encoder cannot use the GPU at all (site A): never retry.
        pub(super) fn disable(&mut self) {
            self.exhausted = true;
            self.next_at = None;
            self.healthy_since = None;
        }
    }

    /// Leaves the GPU frame path: later frames come to the CPU, and the held
    /// frame (whose pixels stayed in VRAM) is read back so it can be encoded
    /// and repeated.
    fn leave_gpu_path(capture: &mut WgcCapture, held: &mut Held) -> Result<(), OtomachiError> {
        capture.set_gpu_frames(false);
        let (data, w, h) = capture.read_gpu_frame()?;
        let (data, cw, ch) = crop_bgra_to_even(data, w, h);
        held.frame.data = data;
        held.width = cw;
        held.height = ch;
        Ok(())
    }

    fn is_idle_timeout(err: &OtomachiError) -> bool {
        matches!(err, OtomachiError::Capture(m) if m.contains("timed out"))
    }

    /// Sends the pending `Stream` event, if any, with the codec config the
    /// encoder has by now. `false` means the pipeline must stop.
    fn send_stream(
        pending: &mut Option<StreamInfo>,
        enc: &WinVideoEncoder,
        tx: &Sink,
        stop: &AtomicBool,
    ) -> bool {
        let Some(mut info) = pending.take() else {
            return true;
        };
        info.codec_config = otomachi_encoder::VideoEncoder::codec_config(enc).map(<[u8]>::to_vec);
        send(tx, PipelineEvent::Stream(info), stop)
    }

    fn drain_and_send(
        pending: &mut Option<StreamInfo>,
        enc: &mut WinVideoEncoder,
        tx: &Sink,
        stop: &AtomicBool,
        stats: &PipelineStats,
    ) {
        match enc.drain_sync() {
            Ok(packets) => {
                if !packets.is_empty() && !send_stream(pending, enc, tx, stop) {
                    return;
                }
                for p in packets {
                    stats.packets.fetch_add(1, Ordering::Relaxed);
                    stats
                        .bytes
                        .fetch_add(p.data.len() as u64, Ordering::Relaxed);
                    if !send(tx, PipelineEvent::Packet(p), stop) {
                        break;
                    }
                }
            }
            Err(e) => warn!("encoder drain failed: {e}"),
        }
    }

    fn run(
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

        // Request GPU/CPU priority once per pipeline start; MMCSS is reverted
        // when this guard is dropped (also on an early error).
        let _priority = priority::PipelinePriority::acquire();
        // 1 ms timer resolution so polling/timeouts can sustain high fps.
        let _timer = HighResTimer::begin();
        let mut capture = WgcCapture::new(config.source.clone());
        capture.set_target_fps(config.fps);
        // ADR-026 step 5: frames stay in VRAM for a hardware MFT, and also for
        // the software MFT when the GPU can convert to NV12. Any failure falls
        // back to the CPU path below; OTOMACHI_GPU_PATH=0 forces it.
        let gpu_path_allowed = std::env::var("OTOMACHI_GPU_PATH").map_or(true, |v| v != "0");
        capture.set_gpu_frames(gpu_path_allowed);
        let (plan, plan_warning) = if config.encoder == "auto" {
            (EncoderPlan::Auto, None)
        } else {
            let list = list_video_encoders(config.codec).unwrap_or_default();
            let ids: Vec<String> = list.iter().filter_map(|e| e.id(config.codec)).collect();
            // An id written when the same GPU was listed under another LUID still resolves.
            let wanted = list
                .iter()
                .find(|e| e.matches(config.codec, &config.encoder))
                .and_then(|e| e.id(config.codec))
                .unwrap_or_else(|| config.encoder.clone());
            plan_encoder(&wanted, &ids)
        };
        if let Some(message) = plan_warning {
            warn!("{message}");
            let _ = send(tx, PipelineEvent::Warning(message), stop);
        }
        let choice = match plan {
            EncoderPlan::Auto => EncoderChoice::Auto,
            EncoderPlan::Software => EncoderChoice::Software,
            EncoderPlan::Hardware { luid } => EncoderChoice::Hardware { luid },
        };
        match plan {
            // The capture device lives on the chosen encoder's adapter so frames stay zero-copy.
            EncoderPlan::Hardware { luid } => {
                info!(
                    luid = format_args!("{luid:#x}"),
                    "capture device created on the selected encoder's adapter"
                );
                capture.set_adapter_luid(Some(luid));
            }
            // The device only exists after `start`: keep GPU frames for a
            // software encoder too, and drop them below if there is no device.
            EncoderPlan::Software => {}
            EncoderPlan::Auto => {}
        }
        rt.block_on(capture.start())?;
        if plan == EncoderPlan::Software && capture.d3d_device().is_none() {
            capture.set_gpu_frames(false);
        }
        info!(source = ?config.source, fps = config.fps, encoder = %config.encoder, "pipeline started");
        let target = describe_target(&config.source);

        let mut pacer = FramePacer::new(config.fps);
        let interval_ns = pacer.interval_ns();
        // shortcut: primary display only; a game on another monitor with a
        // different refresh rate just gets the 60 Hz fallback or the primary's.
        let slack_ns = super::repeat_slack_ns(
            interval_ns,
            otomachi_capture_win::display_refresh_hz().unwrap_or(60.0),
        );
        let initial_wait = repeat_timeout(config.fps);
        let mut encoder: Option<WinVideoEncoder> = None;
        let mut gpu_retry = GpuRetry::new();
        // Sent right before the encoder's first packet: some MFTs (Intel Quick
        // Sync) only expose the codec config once they have produced output.
        let mut pending_stream: Option<StreamInfo> = None;
        let mut held: Option<Held> = None;
        let mut last_thumb: Option<Instant> = None;
        let mut t0: Option<Instant> = None;
        let mut clock = CfrClock::new(config.fps);

        // System audio runs on its own thread (ADR-012). Its packets are placed on
        // the video timeline: the origin is the first video frame, expressed on the
        // QPC clock of the audio chunks.
        let origin_ns: Arc<AtomicI64> = Arc::new(AtomicI64::new(i64::MIN));
        let audio_stop = Arc::new(AtomicBool::new(false));
        let audio_paused = Arc::new(AtomicBool::new(paused.load(Ordering::SeqCst)));
        let audio_worker = if config.audio || config.mic_enabled {
            let sink = tx.clone();
            let stop_audio = Arc::clone(&audio_stop);
            let send_audio: Box<dyn FnMut(PipelineEvent) -> bool + Send> =
                Box::new(move |event| send(&sink, event, &stop_audio));
            match crate::audio::spawn_worker(
                Arc::clone(&origin_ns),
                Arc::clone(&audio_stop),
                Arc::clone(&audio_paused),
                crate::audio::AudioOptions {
                    system: config.audio,
                    mic: config.mic_enabled,
                    mic_device_id: config.mic_device_id.clone(),
                },
                send_audio,
            ) {
                Ok(handle) => Some(handle),
                Err(e) => {
                    warn!("cannot start the audio thread; clips will be video-only: {e}");
                    None
                }
            }
        } else {
            None
        };

        let result = (|| -> Result<(), OtomachiError> {
            let mut was_paused = false;
            let mut last_stats = (Instant::now(), stats.snapshot());
            while !stop.load(Ordering::SeqCst) {
                let is_paused = paused.load(Ordering::SeqCst);
                audio_paused.store(is_paused, Ordering::SeqCst);
                if is_paused {
                    if !was_paused {
                        was_paused = true;
                        origin_ns.store(i64::MIN, Ordering::SeqCst);
                        t0 = None;
                        held = None;
                        // A pending NV12 frame belongs to the old timeline; the
                        // replay buffer is cleared, so drop it on resume.
                        if let Some(enc) = encoder.as_mut() {
                            enc.discard_gpu_readback();
                            // NVENC keeps DEPTH-1 pictures in flight; their old
                            // pts must not survive the timeline reset either.
                            enc.discard_pending();
                        }
                    }
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                if was_paused {
                    was_paused = false;
                    pacer = FramePacer::new(config.fps);
                    clock = CfrClock::new(config.fps);
                    if let Some(enc) = encoder.as_mut() {
                        enc.request_keyframe();
                    }
                    last_stats = (Instant::now(), stats.snapshot());
                    stats.timings.reset_window();
                }
                // Transient GPU failures are retried after a backoff. Drain the
                // CPU encoder first, then force a new encoder on the GPU device
                // (the same mechanism as a resolution change). `held` is cleared
                // so its CPU pixels are never fed to `encode_gpu`, and the next
                // fresh capture frame arrives as a texture.
                if gpu_path_allowed
                    && !capture.gpu_frames()
                    && capture.d3d_device().is_some()
                    && gpu_retry.take_due(Instant::now())
                {
                    if let Some(mut old) = encoder.take() {
                        drain_and_send(&mut pending_stream, &mut old, tx, stop, stats);
                    }
                    held = None;
                    capture.set_gpu_frames(true);
                    info!("GPU frame path restored; recreating the encoder on the capture device");
                }
                if last_stats.0.elapsed() >= super::STATS_LOG_INTERVAL {
                    let now = stats.snapshot();
                    super::log_stats(&last_stats.1, &now, last_stats.0.elapsed(), &stats.timings);
                    last_stats = (Instant::now(), now);
                }

                // Wait until the next frame is due; if nothing new arrives by
                // then, the last frame is repeated (idle source).
                let wait = match (t0, pacer.next_due_ns()) {
                    // Slack: a real frame arriving a bit late still wins over a repeat.
                    (Some(base), Some(due)) => (base
                        + Duration::from_nanos((due + slack_ns).max(0) as u64))
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1)),
                    _ => initial_wait,
                };
                let wait_started = Instant::now();
                let fresh = match rt
                    .block_on(async { tokio::time::timeout(wait, capture.next_frame()).await })
                {
                    Ok(Ok(Some(f))) => Some(f),
                    Ok(Ok(None)) => {
                        return Err(OtomachiError::Capture("capture source ended".into()));
                    }
                    Ok(Err(e)) if is_idle_timeout(&e) => None,
                    Ok(Err(e)) => return Err(e),
                    Err(_elapsed) => None,
                };
                stats.timings.wait.record(wait_started.elapsed());

                let raw_pts = if let Some(f) = fresh {
                    stats.frames_captured.fetch_add(1, Ordering::Relaxed);
                    // Duration of `copy_to_slot` / `copy_frame` inside WGC.
                    stats.timings.copy.record(capture.last_copy_duration());
                    let base = match t0 {
                        Some(base) => base,
                        None => {
                            let base = f.meta.timestamp;
                            t0 = Some(base);
                            origin_ns.store(crate::audio::qpc_origin_of(base), Ordering::SeqCst);
                            base
                        }
                    };
                    let pts = ns_since(base, f.meta.timestamp);
                    let (due_before, skipped_before) = (pacer.next_due_ns(), pacer.skipped_slots());
                    let accepted = pacer.accept(pts);
                    stats
                        .skipped_slots
                        .fetch_add(pacer.skipped_slots() - skipped_before, Ordering::Relaxed);
                    // Grid unchanged: this frame arrived late for a slot a repeat
                    // already filled. Encoding it too would push the timeline ahead
                    // of real time, so it is dropped (the next slot shows it).
                    if !accepted || pacer.next_due_ns() == due_before {
                        stats.frames_dropped.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    let (w, h) = capture
                        .frame_size()
                        .ok_or_else(|| OtomachiError::Capture("missing frame size".into()))?;
                    let CapturedFrame { meta, data } = f;
                    // GPU frames carry no pixels; the crop is applied by the video processor.
                    let (data, cw, ch) = if capture.gpu_frames() {
                        (data, w & !1, h & !1)
                    } else {
                        crop_bgra_to_even(data, w, h)
                    };
                    if cw == 0 || ch == 0 {
                        return Err(OtomachiError::Capture(format!(
                            "frame too small after even crop: {w}x{h}"
                        )));
                    }
                    let (out_width, out_height) = fit_size(cw, ch, config.output_resolution);
                    let old = held.replace(Held {
                        frame: CapturedFrame { meta, data },
                        width: cw,
                        height: ch,
                        out_width,
                        out_height,
                    });
                    // The previous frame is fully encoded: hand its pixel
                    // buffer back to the capture so it is reused.
                    if let Some(old) = old {
                        capture.recycle_buffer(old.frame.data);
                    }
                    // The frame fills slot `due`: never stamp it later than that.
                    due_before.map_or(pts, |d| pts.min(d))
                } else {
                    // Idle source: repeat the last frame to keep CFR + keyframes.
                    let (Some(_), Some(_)) = (t0, held.as_ref()) else {
                        continue;
                    };
                    // The repeat takes the timestamp of the slot it fills, never the
                    // wall clock, so it cannot move the grid.
                    let Some(pts) = pacer.next_due_ns() else {
                        continue;
                    };
                    if !pacer.accept_repeat(pts) {
                        continue;
                    }
                    stats.frames_repeated.fetch_add(1, Ordering::Relaxed);
                    pts
                };

                // CFR: snap the real time to the fps grid (strictly increasing).
                let (pts, duration_ns) = clock.assign(raw_pts);

                let Some(h) = held.as_mut() else { continue };
                h.frame.meta.pts = pts;
                h.frame.meta.duration = Duration::from_nanos(duration_ns.max(1) as u64);

                let current = encoder.as_ref().map(|e| {
                    let s = e.settings();
                    (s.width, s.height)
                });
                if current != Some((h.out_width, h.out_height)) {
                    if let Some(mut old) = encoder.take() {
                        info!(
                            from = ?current, to = ?(h.out_width, h.out_height),
                            "resolution changed; recreating encoder"
                        );
                        drain_and_send(&mut pending_stream, &mut old, tx, stop, stats);
                    }
                    let codec = config.codec;
                    let gpu_device = if capture.gpu_frames() {
                        capture.d3d_device()
                    } else {
                        None
                    };
                    let enc = WinVideoEncoder::with_choice(
                        EncoderSettings {
                            width: h.out_width,
                            height: h.out_height,
                            fps: config.fps,
                            bitrate_kbps: config.bitrate_kbps,
                            gop_frames: config.fps,
                            codec,
                        },
                        true,
                        gpu_device,
                        choice,
                        nvenc_preset_for(&config.quality_preset),
                    )?;
                    if capture.gpu_frames() && !enc.gpu_active() {
                        warn!(backend = %enc.backend_name(), "GPU frame path unavailable; using the CPU path");
                        // Site A is permanent for this pipeline session.
                        gpu_retry.disable();
                        leave_gpu_path(&mut capture, h)?;
                    }
                    if let Err(message) = check_encoder_allowed(
                        enc.backend_name(),
                        enc.is_hardware(),
                        config.allow_software_encoder || choice == EncoderChoice::Software,
                    ) {
                        return Err(OtomachiError::Encoding(message));
                    }
                    if !enc.is_hardware() {
                        warn!(backend = %enc.backend_name(), "using the CPU H.264 encoder (allowed by config)");
                    }
                    let info = StreamInfo {
                        width: h.out_width,
                        height: h.out_height,
                        codec,
                        codec_config: None,
                        backend: enc.backend_name().to_string(),
                        hardware: enc.is_hardware(),
                        adapter: enc.adapter_name().map(str::to_string).or_else(|| {
                            encoder_adapter(
                                config.codec,
                                enc.backend_name(),
                                enc.is_hardware(),
                                choice,
                            )
                        }),
                        gpu_path: capture.gpu_frames() && enc.gpu_active(),
                        target: target.clone(),
                    };
                    pending_stream = Some(info);
                    encoder = Some(enc);
                }
                let Some(enc) = encoder.as_mut() else {
                    continue;
                };

                // Thumbnail source: one frame every 2 s. On the GPU path the
                // readback is queued here and collected without waiting on a
                // later iteration, so the GPU never stalls this thread.
                let thumb_due = last_thumb.is_none_or(|t| t.elapsed() >= Duration::from_secs(2));
                let mut thumb = None;
                if capture.gpu_frames() {
                    thumb = capture
                        .try_collect_gpu_readback()
                        .ok()
                        .flatten()
                        .and_then(|(d, w, h)| crate::thumbnail::downscale_bgra(&d, w, h));
                    if thumb_due {
                        last_thumb = Some(Instant::now());
                        let _ = capture.request_gpu_readback();
                    }
                } else if thumb_due {
                    last_thumb = Some(Instant::now());
                    thumb = crate::thumbnail::downscale_bgra(&h.frame.data, h.width, h.height);
                }
                if let Some(t) = thumb
                    && !send(tx, PipelineEvent::Thumbnail(t), stop)
                {
                    return Ok(());
                }

                let started = Instant::now();
                let encode_result = if capture.gpu_frames() {
                    let Some(g) = capture.gpu_frame() else {
                        continue;
                    };
                    let (pts, dur) = (h.frame.meta.pts, h.frame.meta.duration);
                    enc.encode_gpu(&g.texture, h.width, h.height, pts, dur)
                } else {
                    enc.encode_scaled_sync(&h.frame, h.width as usize, h.height as usize)
                };
                let encode_elapsed = started.elapsed();
                stats.timings.encode.record(encode_elapsed);
                let packets = match encode_result {
                    Ok(p) => p,
                    Err(e) => {
                        if !capture.gpu_frames() {
                            return Err(e);
                        }
                        warn!(error = %e, "GPU encode failed; switching to the CPU path");
                        // `drain_sync` submits the frame pending in the NV12
                        // ring before draining the MFT, so no frame is lost.
                        if let Some(mut old) = encoder.take() {
                            drain_and_send(&mut pending_stream, &mut old, tx, stop, stats);
                        }
                        if gpu_path_allowed && capture.d3d_device().is_some() {
                            if gpu_retry.on_failure(Instant::now()) {
                                warn!("GPU frame path retries exhausted; staying on the CPU path");
                            } else {
                                info!("GPU frame path retry scheduled");
                            }
                        }
                        leave_gpu_path(&mut capture, h)?;
                        continue;
                    }
                };
                stats.frames_encoded.fetch_add(1, Ordering::Relaxed);
                if capture.gpu_frames() {
                    gpu_retry.on_healthy(started);
                }
                if encode_elapsed > Duration::from_nanos(2 * interval_ns as u64) {
                    stats.slow_encodes.fetch_add(1, Ordering::Relaxed);
                }
                if !packets.is_empty() && !send_stream(&mut pending_stream, enc, tx, stop) {
                    return Ok(());
                }
                for p in packets {
                    stats.packets.fetch_add(1, Ordering::Relaxed);
                    stats
                        .bytes
                        .fetch_add(p.data.len() as u64, Ordering::Relaxed);
                    if !send(tx, PipelineEvent::Packet(p), stop) {
                        return Ok(());
                    }
                }
            }
            Ok(())
        })();

        // Capture first: WGC `Close()` can hang once the encoder that shares its
        // D3D11 device is gone. No more frames are fed, so draining is unaffected.
        if let Err(e) = rt.block_on(capture.stop()) {
            warn!("capture stop failed: {e}");
        }
        if let Some(mut enc) = encoder.take() {
            drain_and_send(&mut pending_stream, &mut enc, tx, stop, stats);
        }
        // Audio ends with the video generation: stop its thread (it drains its
        // encoder and sends the last frames) before reporting this pipeline done.
        audio_stop.store(true, Ordering::SeqCst);
        if let Some(handle) = audio_worker {
            if handle.join().is_err() {
                warn!("audio thread panicked");
            }
        }
        info!("pipeline stopped");
        result
    }

    fn ns_since(base: Instant, now: Instant) -> i64 {
        i64::try_from(now.saturating_duration_since(base).as_nanos()).unwrap_or(i64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn failed_explicit_encoder_falls_back_to_auto_once() {
        let unsupported = OtomachiError::Unsupported("encoder is not available".into());
        let w = auto_fallback_warning("nvenc:h264:0000000000017576", &unsupported).unwrap();
        assert!(w.contains("NVENC por Media Foundation") && w.contains("Automático"));
        assert!(auto_fallback_warning("amd:h264:00000000000000cd", &unsupported).is_some());
        // Auto has nothing to fall back to, and other errors keep the normal recovery.
        assert!(auto_fallback_warning("auto", &unsupported).is_none());
        assert!(
            auto_fallback_warning("nvenc:h264:01", &OtomachiError::Capture("x".into())).is_none()
        );
    }

    #[test]
    fn plan_encoder_resolves_and_falls_back_when_missing() {
        let ids = vec![
            "nvenc:h264:00000000000000ab".to_string(),
            "software:h264".to_string(),
        ];
        assert_eq!(plan_encoder("auto", &ids), (EncoderPlan::Auto, None));
        assert_eq!(
            plan_encoder("software:h264", &ids),
            (EncoderPlan::Software, None)
        );
        assert_eq!(
            plan_encoder("nvenc:h264:00000000000000ab", &ids),
            (EncoderPlan::Hardware { luid: 0xab }, None)
        );
        let (plan, warning) = plan_encoder("amd:h264:00000000000000cd", &ids);
        assert_eq!(plan, EncoderPlan::Auto);
        assert!(warning.is_some_and(|w| w.contains("not available")));
    }

    #[test]
    fn plan_encoder_reassigns_changed_luid_only_when_unambiguous() {
        let one = vec!["nvenc:h264:000000000000873c".to_string()];
        assert_eq!(
            plan_encoder("nvenc:h264:000000000000b201", &one),
            (EncoderPlan::Hardware { luid: 0x873c }, None)
        );
        let two = vec![
            "nvenc:h264:000000000000873c".to_string(),
            "nvenc:h264:0000000000000001".to_string(),
        ];
        let (plan, warning) = plan_encoder("nvenc:h264:000000000000b201", &two);
        assert_eq!(plan, EncoderPlan::Auto);
        assert!(warning.is_some());
        let (plan, warning) = plan_encoder("amd:h264:000000000000b201", &one);
        assert_eq!(plan, EncoderPlan::Auto);
        assert!(warning.is_some());
    }

    #[test]
    fn software_encoder_needs_opt_in() {
        assert!(check_encoder_allowed("NVENC", true, false).is_ok());
        assert!(check_encoder_allowed("CPU", false, true).is_ok());
        let msg = check_encoder_allowed("CPU", false, false).unwrap_err();
        assert!(msg.contains("allow_software_encoder"), "{msg}");
    }

    #[test]
    fn auto_switch_needs_two_stable_checks_and_keeps_a_live_game() {
        let (game, other, monitor) = ("game", "other", "mon");
        let mut p = None;
        // Game appears: first check waits, second switches.
        assert!(!auto_should_switch(&monitor, &game, false, true, &mut p));
        assert!(auto_should_switch(&monitor, &game, false, true, &mut p));
        // A flapping resolution never reaches two in a row.
        assert!(!auto_should_switch(&monitor, &game, false, true, &mut p));
        assert!(!auto_should_switch(&monitor, &other, false, true, &mut p));
        assert!(!auto_should_switch(&monitor, &game, false, true, &mut p));
        // Back on the current target resets the count.
        assert!(!auto_should_switch(&monitor, &monitor, true, true, &mut p));
        assert!(p.is_none());
        // Alt-tab: fallback to the monitor while the game window exists -> keep.
        for _ in 0..5 {
            assert!(!auto_should_switch(&game, &monitor, true, true, &mut p));
        }
        // Game window gone: go back to the monitor after two checks.
        assert!(!auto_should_switch(&game, &monitor, true, false, &mut p));
        assert!(auto_should_switch(&game, &monitor, true, false, &mut p));
        // Seeded target (monitor captured at start) vs a game that showed up at once.
        set_active_auto(Some(CaptureSource::Monitor {
            id: 0,
            name: "m".into(),
        }));
        let seed = active_auto().unwrap();
        let appeared = CaptureSource::Application { pid: 7 };
        let mut q = None;
        assert!(!auto_should_switch(&seed, &appeared, false, true, &mut q));
        assert!(auto_should_switch(&seed, &appeared, false, true, &mut q));
        set_active_auto(None);
        // Another fullscreen game replaces the current one even if it is alive.
        assert!(!auto_should_switch(&game, &other, false, true, &mut p));
        assert!(auto_should_switch(&game, &other, false, true, &mut p));
    }

    #[test]
    fn parse_dynamic_sources() {
        assert_eq!(parse_dynamic_source("auto"), Some(DynamicSource::Auto));
        assert_eq!(parse_dynamic_source(" AUTO "), Some(DynamicSource::Auto));
        assert_eq!(
            parse_dynamic_source("process:game.exe"),
            Some(DynamicSource::Process("game.exe".into()))
        );
        assert_eq!(
            parse_dynamic_source("process: My Game.exe "),
            Some(DynamicSource::Process("My Game.exe".into()))
        );
        assert_eq!(parse_dynamic_source("process:"), None);
        assert_eq!(parse_dynamic_source("monitor:0"), None);
        assert_eq!(parse_dynamic_source("window:auto"), None);
    }

    /// Source frames at `k * interval + jitter(k)`; each frame is offered to a
    /// pacer the way the pipeline does (accepted unless dropped). Returns drops.
    fn drops_with_jitter(fps: u32, source_div: i64, jitter: impl Fn(i64) -> i64) -> usize {
        let mut p = FramePacer::new(fps);
        let step = p.interval_ns() * source_div;
        (0..200)
            .filter(|k| !p.accept(1_000_000_000 + k * step + jitter(*k)))
            .count()
    }

    #[test]
    fn pacer_steady_slow_source_never_drops() {
        // Source at half the target rate.
        assert_eq!(drops_with_jitter(60, 2, |_| 0), 0);
    }

    #[test]
    fn pacer_tolerates_jitter_of_a_third_of_the_interval() {
        let third = FramePacer::new(60).interval_ns() / 3;
        // Source at the target rate; alternating early/late frames. The first
        // frame is on time, which fixes the grid.
        let jitter = |k: i64| match k % 3 {
            1 => third,
            2 => -third,
            _ => 0,
        };
        assert_eq!(drops_with_jitter(60, 1, jitter), 0);
    }

    #[test]
    fn pacer_late_frame_after_repeat_is_not_dropped() {
        let mut p = FramePacer::new(60);
        let i = p.interval_ns();
        assert!(p.accept(0));
        // Nothing arrived by `due + i/2`: repeat at that time.
        assert!(p.accept_repeat(i + i / 2));
        let due = p.next_due_ns();
        // A real frame captured just before the repeat arrives late: accepted
        // once, grid unchanged.
        assert!(p.accept(i + i * 2 / 5));
        assert_eq!(p.next_due_ns(), due);
        // A second early frame is a normal drop.
        assert!(!p.accept(i + i * 2 / 5 + 1));
    }

    #[test]
    fn pacer_fast_source_still_drops_to_target() {
        // 3x faster than the target: roughly two of three frames are dropped.
        let mut p = FramePacer::new(60);
        let step = p.interval_ns() / 3;
        let kept = (0..300).filter(|k| p.accept(k * step)).count();
        assert!((95..=105).contains(&kept), "kept {kept}");
    }

    #[test]
    fn parse_source_variants() {
        assert_eq!(
            parse_source("monitor:2").unwrap(),
            CaptureSource::Monitor {
                id: 2,
                name: "Monitor 2".into()
            }
        );
        assert_eq!(
            parse_source("window:Notepad: a").unwrap(),
            CaptureSource::Window {
                name: "Notepad: a".into()
            }
        );
        assert!(parse_source("monitor:x").is_err());
        assert!(parse_source("window:").is_err());
        assert!(parse_source("foo").is_err());
        assert!(parse_source("app:1").is_err());
    }

    #[test]
    fn crop_even_is_noop_and_crop_odd_drops_edge() {
        let even: Vec<u8> = (0..4 * 2 * 2).map(|i| i as u8).collect();
        let (d, w, h) = crop_bgra_to_even(even.clone(), 2, 2);
        assert_eq!((w, h, d), (2, 2, even));

        // 3x3 -> 2x2; pixel value encodes (x,y) in the first byte.
        let mut src = Vec::new();
        for y in 0..3u8 {
            for x in 0..3u8 {
                src.extend_from_slice(&[y * 10 + x, 0, 0, 255]);
            }
        }
        let (d, w, h) = crop_bgra_to_even(src, 3, 3);
        assert_eq!((w, h), (2, 2));
        assert_eq!(d.len(), 2 * 2 * 4);
        let firsts: Vec<u8> = d.chunks(4).map(|p| p[0]).collect();
        assert_eq!(firsts, vec![0, 1, 10, 11]);

        let (d, w, h) = crop_bgra_to_even(vec![0; 4], 1, 1);
        assert_eq!((w, h), (0, 0));
        assert!(d.is_empty());
    }

    #[test]
    fn fit_size_keeps_aspect_stays_even_and_never_upscales() {
        use otomachi_common::OutputResolution as R;
        assert_eq!(fit_size(2560, 1440, R::P1080), (1920, 1080));
        assert_eq!(fit_size(1920, 1080, R::P720), (1280, 720));
        assert_eq!(fit_size(3840, 2160, R::P720), (1280, 720));
        assert_eq!(fit_size(3440, 1440, R::P1080), (1920, 804));
        assert_eq!(fit_size(1366, 768, R::P720), (1280, 720));
        assert_eq!(fit_size(800, 1600, R::P720), (360, 720));
        // No upscale and native pass through.
        assert_eq!(fit_size(1920, 1080, R::P1080), (1920, 1080));
        assert_eq!(fit_size(1280, 720, R::P1080), (1280, 720));
        assert_eq!(fit_size(1024, 768, R::P720), (960, 720));
        assert_eq!(fit_size(640, 480, R::P720), (640, 480));
        assert_eq!(fit_size(3840, 2160, R::Native), (3840, 2160));
        for (w, h) in [(2560, 1440), (2000, 1002), (3000, 1998), (1922, 1082)] {
            for r in [R::P1080, R::P720] {
                let (ow, oh) = fit_size(w, h, r);
                assert!(
                    ow % 2 == 0 && oh % 2 == 0 && ow >= 2 && oh >= 2,
                    "{w}x{h} {r:?}"
                );
                let ratio = (f64::from(ow) / f64::from(oh)) / (f64::from(w) / f64::from(h));
                assert!((ratio - 1.0).abs() < 0.01, "{w}x{h} -> {ow}x{oh}");
            }
        }
    }

    #[test]
    fn pacer_limits_rate_without_drift() {
        // 144 Hz source -> 60 fps target over 1 s.
        let mut pacer = FramePacer::new(60);
        let src_interval = 1_000_000_000 / 144;
        let accepted = (0..144).filter(|i| pacer.accept(i * src_interval)).count();
        assert!((58..=62).contains(&accepted), "accepted {accepted}");

        // Source at or below target passes everything.
        let mut pacer = FramePacer::new(60);
        let step = 1_000_000_000 / 60;
        assert!((0..60).all(|i| pacer.accept(i * step)));
    }

    #[test]
    fn pacer_resyncs_after_stall_without_burst() {
        let mut pacer = FramePacer::new(30);
        let step = 1_000_000_000 / 30;
        assert!(pacer.accept(0));
        // 1 s stall, then frames arrive at 120 Hz.
        let base = 1_000_000_000;
        let accepted = (0..12)
            .filter(|i| pacer.accept(base + i * 1_000_000_000 / 120))
            .count();
        assert!(accepted <= 4, "burst of {accepted}");
        assert!(accepted >= 2);
        let _ = step;
    }

    #[test]
    fn stats_rates_are_per_second_deltas() {
        let prev = StatsSnapshot {
            frames_captured: 100,
            frames_encoded: 120,
            ..StatsSnapshot::default()
        };
        let now = StatsSnapshot {
            frames_captured: 1300,
            frames_encoded: 3720,
            frames_repeated: 2400,
            frames_dropped: 60,
            slow_encodes: 3,
            ..StatsSnapshot::default()
        };
        assert_eq!(
            super::stats_rates(&prev, &now, 60.0),
            [20.0, 60.0, 40.0, 1.0, 0.05, 0.0]
        );
    }

    #[test]
    fn stage_histogram_reports_p50_and_p99_per_window() {
        let timings = StageTimings::default();
        for _ in 0..50 {
            timings.wait.record(Duration::from_micros(500));
        }
        for _ in 0..30 {
            timings.wait.record(Duration::from_millis(5));
        }
        for _ in 0..19 {
            timings.wait.record(Duration::from_millis(80));
        }
        // Beyond 100 ms saturates in the overflow bucket.
        timings.wait.record(Duration::from_millis(250));
        timings.copy.record(Duration::from_millis(3));
        timings.encode.record(Duration::from_millis(7));
        let first = timings.window();
        assert_eq!(first.wait.samples, 100);
        assert_eq!(first.wait.p50_ms, 0.5);
        assert_eq!(first.wait.p99_ms, 80.0);
        assert_eq!((first.copy.p50_ms, first.copy.p99_ms), (3.0, 3.0));
        assert_eq!((first.encode.p50_ms, first.encode.p99_ms), (7.0, 7.0));
        // The next window only sees new samples, not cumulative totals.
        for _ in 0..4 {
            timings.wait.record(Duration::from_millis(2));
        }
        let second = timings.window();
        assert_eq!(second.wait.samples, 4);
        assert_eq!((second.wait.p50_ms, second.wait.p99_ms), (2.0, 2.0));
        assert_eq!((second.copy.samples, second.encode.samples), (0, 0));
        // A reset starts an empty window (used when capture resumes).
        timings.reset_window();
        let third = timings.window();
        assert_eq!((third.wait.samples, third.wait.p50_ms), (0, 0.0));
    }

    #[test]
    fn cfr_clock_removes_jitter_and_is_strictly_increasing() {
        let mut clock = CfrClock::new(60);
        // Jittery real timestamps around a 16.67 ms cadence (±5 ms).
        let jitter = [0i64, 4, -5, 3, -2, 5, -4, 1, 0, -3, 2, 5];
        let mut prev: Option<i64> = None;
        for (i, j) in jitter.iter().enumerate() {
            let raw = (i as i64 * 1_000_000_000 / 60 + j * 1_000_000).max(0);
            let (pts, dur) = clock.assign(raw);
            assert_eq!(pts, clock.slot_ns(i as i64), "frame {i}");
            assert!((16_666_666..=16_666_667).contains(&dur));
            if let Some(p) = prev {
                assert!(pts > p);
            }
            prev = Some(pts);
        }
    }

    #[test]
    fn cfr_clock_resolves_collisions_and_keeps_stall_gaps() {
        let mut clock = CfrClock::new(30);
        let step = 1_000_000_000 / 30;
        assert_eq!(clock.assign(0).0, 0);
        // Two frames landing on the same slot are pushed to consecutive slots.
        assert_eq!(clock.assign(step / 10).0, clock.slot_ns(1));
        assert_eq!(clock.assign(step / 10).0, clock.slot_ns(2));
        // A 1 s stall leaves a gap of whole frames, never a fractional one.
        let (pts, _) = clock.assign(1_000_000_000 + 7_000_000);
        assert_eq!(pts, clock.slot_ns(30));
        // Exactly representable ticks at 90 kHz for common rates.
        for fps in [24, 30, 60, 120, 144] {
            let c = CfrClock::new(fps);
            assert_eq!(c.slot_ns(i64::from(fps)), 1_000_000_000);
        }
    }

    /// Runner stub whose current generation is fixed.
    struct FixedGeneration(u64);

    impl CaptureRunner for FixedGeneration {
        fn restart(
            &mut self,
            _: &str,
            _: u32,
            _: u32,
            _: otomachi_common::Codec,
        ) -> Result<(), OtomachiError> {
            Ok(())
        }
        fn generation(&self) -> u64 {
            self.0
        }
        fn stop(&mut self) {}
    }

    #[tokio::test]
    async fn forward_events_drops_stale_generations() {
        use otomachi_encoder::EncodedPacket;

        let dir = tempfile::tempdir().unwrap();
        let mut config = otomachi_common::EngineConfig::default();
        config.replay_duration_seconds = 5;
        config.target_fps = 30;
        let mut service = EngineService::new(config, dir.path()).unwrap();
        service.attach_capture_runner(Box::new(FixedGeneration(2)));
        service.start_replay().unwrap();
        let service = Arc::new(Mutex::new(service));

        let (tx, rx) = tokio::sync::mpsc::channel(16);
        let forwarder = tokio::spawn(forward_events(rx, Arc::clone(&service)));

        let packet = |pts: i64| {
            PipelineEvent::Packet(EncodedPacket {
                pts_ns: pts,
                duration: Duration::from_millis(33),
                data: vec![0, 0, 0, 1, 0x65],
                is_keyframe: pts == 0,
            })
        };
        // Generation 1 was replaced by generation 2: its events must be ignored.
        tx.send((1, packet(0))).await.unwrap();
        tx.send((2, packet(0))).await.unwrap();
        tx.send((1, packet(33_000_000))).await.unwrap();
        tx.send((2, packet(33_000_000))).await.unwrap();
        drop(tx);
        forwarder.await.unwrap();

        // 2 packets out of a 180-packet buffer ((5 + 1) s x 30 fps) = 1.1 %.
        let usage = service.lock().await.status().buffer_usage_percent;
        assert_eq!(usage, 1.1);
    }

    /// Runs the pipeline's pacing decisions against a vblank source: refresh
    /// `hz`, `loss` of the refreshes never delivered, delivery delayed by 0..=`jitter_ms`.
    /// Returns `(encoded, repeated, skipped_slots)` over `secs` seconds.
    fn simulate(fps: u32, hz: f64, loss: f64, jitter_ms: i64, secs: i64) -> (u64, u64, u64) {
        let mut seed = 12345u64;
        let mut rnd = move || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) as f64 / (1u64 << 31) as f64
        };
        let period = 1e9 / hz;
        // (capture pts, arrival time), in delivery order.
        let mut frames = Vec::new();
        let mut k = 0.0;
        while (k * period) < (secs * 1_000_000_000) as f64 {
            if rnd() >= loss {
                let pts = (k * period) as i64;
                // WGC delivers in order: a late frame holds back the ones behind it.
                let last = frames.last().map_or(0, |f: &(i64, i64)| f.1);
                frames.push((pts, last.max(pts + (rnd() * jitter_ms as f64 * 1e6) as i64)));
            }
            k += 1.0;
        }
        let mut pacer = FramePacer::new(fps);
        let slack = repeat_slack_ns(pacer.interval_ns(), hz);
        let (mut encoded, mut repeated) = (0u64, 0u64);
        let mut now = 0i64;
        let mut i = 0;
        let end = secs * 1_000_000_000;
        while now < end && i < frames.len() {
            let deadline = pacer.next_due_ns().map_or(i64::MAX, |d| d + slack);
            if frames[i].1 <= deadline {
                let (pts, arrival) = frames[i];
                i += 1;
                now = now.max(arrival);
                let before = pacer.next_due_ns();
                if pacer.accept(pts) && pacer.next_due_ns() != before {
                    encoded += 1;
                }
            } else {
                now = deadline;
                let due = pacer.next_due_ns().unwrap();
                assert!(pacer.accept_repeat(due));
                encoded += 1;
                repeated += 1;
            }
        }
        (encoded, repeated, pacer.skipped_slots())
    }

    #[test]
    fn pacer_holds_120_on_a_143_hz_source_with_lost_refreshes() {
        let (encoded, repeated, skipped) = simulate(120, 143.9, 0.10, 7, 60);
        let rate = encoded as f64 / 60.0;
        assert!(
            (119.5..=120.5).contains(&rate),
            "encoded {rate} fps rep {repeated} skip {skipped}"
        );
        assert_eq!(skipped, 0, "repeated {repeated}");
        // A clean source needs no repeats at all.
        let (encoded, repeated, skipped) = simulate(120, 143.9, 0.0, 0, 60);
        assert!((119.5..=120.5).contains(&(encoded as f64 / 60.0)));
        assert_eq!((repeated, skipped), (0, 0));
    }

    #[test]
    fn repeat_slack_is_at_least_one_and_a_half_refreshes() {
        // 120 fps on 143 Hz: ~10.4 ms (above interval / 2 = 4.2 ms).
        let s = repeat_slack_ns(8_333_333, 143.0);
        assert!((10_000_000..=10_600_000).contains(&s), "{s}");
        // 30 fps: half an interval (16.7 ms) wins.
        assert_eq!(repeat_slack_ns(33_333_333, 143.0), 16_666_666);
    }

    #[test]
    fn repeat_timeout_scales_with_fps() {
        let t = repeat_timeout(60);
        assert!(t >= Duration::from_micros(24_900) && t <= Duration::from_micros(25_100));
        assert!(repeat_timeout(240) >= Duration::from_millis(5));
    }

    #[test]
    fn gpu_retry_backoff_is_30_60_120_240_300_then_exhausted() {
        use super::win::GpuRetry;
        let mut now = Instant::now();
        let mut retry = GpuRetry::new();
        for wait in [30u64, 60, 120, 240, 300] {
            assert!(!retry.on_failure(now));
            assert!(!retry.due(now + Duration::from_secs(wait - 1)), "{wait}s");
            assert!(retry.due(now + Duration::from_secs(wait)), "{wait}s");
            assert!(retry.take_due(now + Duration::from_secs(wait)), "{wait}s");
            assert!(!retry.due(now + Duration::from_secs(wait)), "consumed");
            now += Duration::from_secs(wait);
        }
        // The sixth failure ends the budget and is warned about only once.
        assert!(retry.on_failure(now));
        assert!(!retry.due(now + Duration::from_secs(600)));
        assert!(!retry.on_failure(now + Duration::from_secs(600)));
    }

    #[test]
    fn gpu_retry_resets_after_60s_healthy_and_stays_off_when_disabled() {
        use super::win::GpuRetry;
        let t = Instant::now();
        let mut retry = GpuRetry::new();
        retry.on_failure(t); // 30 s backoff pending
        retry.on_healthy(t);
        retry.on_healthy(t + Duration::from_secs(59));
        assert!(retry.due(t + Duration::from_secs(30)), "not reset yet");
        let healthy = t + Duration::from_secs(60);
        retry.on_healthy(healthy);
        assert!(!retry.due(t + Duration::from_secs(300)), "budget reset");
        assert!(!retry.on_failure(healthy));
        assert!(retry.due(healthy + Duration::from_secs(30)), "back to 30 s");

        let mut disabled = GpuRetry::new();
        disabled.disable(); // site A: no GPU path at all
        assert!(!disabled.on_failure(t));
        assert!(!disabled.due(t + Duration::from_secs(600)));
    }
}
