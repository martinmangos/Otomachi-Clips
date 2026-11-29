//! Benchmark-only cuts of the video pipeline, to measure what each stage
//! costs (ADR-044). Only while benchmarking (`OTOMACHI_METRICS`), chosen with
//! `OTOMACHI_BENCH_CUT`; the app's own recording never takes them.

use otomachi_encoder_win::PreparedFrame;

use super::encoding::{EncodeError, Which};
use super::video::VideoLoop;
use super::*;

/// Slots encoded normally before capture stops, so the encoder is warm.
const WARM_UP_FRAMES: u64 = 60;
/// How often Windows delivers once a cut stops the capture.
const FROZEN: Duration = Duration::from_secs(1);

/// `OTOMACHI_BENCH_DELIVERY_US`: a fixed `MinUpdateInterval` instead of the
/// one the capture would choose, to measure what each delivery costs.
pub(super) fn fixed_delivery() -> Option<Duration> {
    std::env::var_os("OTOMACHI_METRICS")?;
    let micros = std::env::var("OTOMACHI_BENCH_DELIVERY_US").ok()?;
    let interval = Duration::from_micros(micros.parse().ok()?);
    warn!(?interval, "benchmark: fixed capture delivery interval");
    Some(interval)
}

/// `OTOMACHI_BENCH_ROUTE=split-gpus` (ADR-045): capture and conversion on the
/// power-saving GPU, encoding on the process's default one. It needs the
/// benchmark build that runs on the high-performance GPU.
pub(super) fn split_gpus() -> bool {
    std::env::var_os("OTOMACHI_METRICS").is_some()
        && std::env::var("OTOMACHI_BENCH_ROUTE").is_ok_and(|route| route == "split-gpus")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cut {
    /// Frames are chosen as usual and given back at once.
    Acquire,
    /// Frames are chosen and held, and nothing reads them.
    Retain,
    /// Each slot's frame is converted to NV12 and not encoded.
    Convert,
    /// Capture nearly stops; the last two frames are converted and encoded.
    EncodeStill,
    /// Capture nearly stops; two pictures converted once are encoded.
    EncodePrepared,
}

impl Cut {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "acquire" => Some(Self::Acquire),
            "retain" => Some(Self::Retain),
            "convert" => Some(Self::Convert),
            "still" => Some(Self::EncodeStill),
            "prepared" => Some(Self::EncodePrepared),
            _ => None,
        }
    }

    pub(super) fn from_environment() -> Option<Self> {
        std::env::var_os("OTOMACHI_METRICS")?;
        let name = std::env::var("OTOMACHI_BENCH_CUT").ok()?;
        let cut = Self::parse(&name);
        match cut {
            Some(cut) => warn!(?cut, "benchmark cut: this pipeline records incompletely"),
            None => warn!(name, "unknown benchmark cut ignored"),
        }
        cut
    }

    /// Whether the encoder gets any frame.
    const fn encodes(self) -> bool {
        matches!(self, Self::EncodeStill | Self::EncodePrepared)
    }
}

/// The state of the running cut.
#[derive(Default)]
pub(super) struct CutState {
    pub(super) cut: Option<Cut>,
    frozen: bool,
    prepared: Vec<PreparedFrame>,
    slot: u64,
}

impl CutState {
    pub(super) fn from_environment() -> Self {
        Self {
            cut: Cut::from_environment(),
            ..Self::default()
        }
    }
}

impl VideoLoop<'_> {
    /// Does the cut's version of the slot. `false`: encode it as usual.
    pub(super) fn cut_slot(&mut self) -> Result<bool, OtomachiError> {
        let Some(cut) = self.cut.cut else {
            return Ok(false);
        };
        if cut.encodes() {
            return self.encode_without_capture(cut);
        }
        if cut == Cut::Convert {
            self.ensure_encoder()?;
            let started = Instant::now();
            if let (Some(enc), Some(held), Some(frame)) = (
                self.encoder.as_mut(),
                self.held.as_ref(),
                self.capture.gpu_frame(),
            ) {
                enc.convert_gpu(&frame.texture, held.width, held.height)?;
            }
            self.time(crate::pipeline::Stage::Encode, started);
        }
        Ok(true)
    }

    /// After the warm-up, stops the capture and encodes what it already has,
    /// alternating two pictures so the encoder sees motion.
    fn encode_without_capture(&mut self, cut: Cut) -> Result<bool, OtomachiError> {
        let encoded = self.stats.frames_encoded.load(Ordering::Relaxed);
        if !self.cut.frozen {
            if encoded < WARM_UP_FRAMES || self.capture.previous_gpu_frame().is_none() {
                return Ok(false);
            }
            if cut == Cut::EncodePrepared {
                self.prepare_two()?;
            }
            self.capture.freeze_delivery(FROZEN);
            self.cut.frozen = true;
        }
        self.cut.slot += 1;
        let started = Instant::now();
        let packets = if cut == Cut::EncodePrepared {
            let (Some(enc), Some(held)) = (self.encoder.as_mut(), self.held.as_ref()) else {
                return Ok(true);
            };
            let picture = &self.cut.prepared[(self.cut.slot % 2) as usize];
            let meta = &held.frame.meta;
            enc.encode_prepared(picture, meta.pts, meta.duration)?
        } else {
            let which = if self.cut.slot % 2 == 0 {
                Which::Current
            } else {
                Which::Previous
            };
            match self.encode_held(which) {
                Ok(packets) => packets.unwrap_or_default(),
                Err(EncodeError::Gpu(e) | EncodeError::Fatal(e)) => return Err(e),
            }
        };
        self.time(crate::pipeline::Stage::Encode, started);
        self.stats.frames_encoded.fetch_add(1, Ordering::Relaxed);
        // A gone receiver ends the run loop at the next slot.
        let _ = self.emit(packets);
        Ok(true)
    }

    fn prepare_two(&mut self) -> Result<(), OtomachiError> {
        let frames = [self.capture.gpu_frame(), self.capture.previous_gpu_frame()];
        let (Some(enc), Some(held)) = (self.encoder.as_mut(), self.held.as_ref()) else {
            return Ok(());
        };
        for frame in frames.into_iter().flatten() {
            self.cut
                .prepared
                .push(enc.prepare_gpu(&frame.texture, held.width, held.height)?);
        }
        if self.cut.prepared.len() < 2 {
            return Err(OtomachiError::Capture("no two frames to prepare".into()));
        }
        Ok(())
    }
}
