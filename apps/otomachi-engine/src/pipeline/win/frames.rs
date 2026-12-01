//! Which frame fills the next slot of the constant-frame-rate grid: a new one,
//! after backfilling the slots before it, or a repeat of the held one.

use super::cut::Cut;
use super::encoding::{EncodeError, Held, Which};
use super::video::{Flow, VideoLoop};
use super::*;
use crate::pipeline::{
    MAX_BACKFILL, Pacing, can_backfill, crop_bgra_to_even, encoded_size, repeat_timeout,
};

/// What the loop does next.
pub(super) enum Slot {
    /// Encode the held frame at this timestamp.
    Encode(i64),
    /// Nothing for this iteration.
    Skip,
    /// The receiver is gone.
    Stop,
}

fn is_idle_timeout(err: &OtomachiError) -> bool {
    matches!(err, OtomachiError::Capture(m) if m.contains("timed out"))
}

fn ns_since(base: Instant, now: Instant) -> i64 {
    i64::try_from(now.saturating_duration_since(base).as_nanos()).unwrap_or(i64::MAX)
}

impl VideoLoop<'_> {
    /// Waits for the next frame until its slot is due; if nothing new arrives
    /// by then, the last frame is repeated (idle source).
    pub(super) fn next_slot(&mut self) -> Result<Slot, OtomachiError> {
        let wait = match (self.t0, self.pacer.next_due_ns()) {
            // Slack: a real frame arriving a bit late still wins over a repeat.
            (Some(base), Some(due)) => (base
                + Duration::from_nanos((due + self.slack_ns).max(0) as u64))
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1)),
            _ => repeat_timeout(self.config.fps),
        };
        let not_before = self.earliest_wanted();
        let capture = &mut self.capture;
        capture.set_not_before(not_before);
        let next = self
            .rt
            .block_on(async { tokio::time::timeout(wait, capture.next_frame()).await });
        match next {
            Ok(Ok(Some(frame))) => self.on_new_frame(frame),
            Ok(Ok(None)) => Err(OtomachiError::Capture("capture source ended".into())),
            Ok(Err(e)) if is_idle_timeout(&e) => self.repeat_slot(),
            Ok(Err(e)) => Err(e),
            Err(_elapsed) => self.repeat_slot(),
        }
    }

    /// Older frames would be dropped by the pacer: the capture can skip
    /// copying them.
    fn earliest_wanted(&self) -> Option<Instant> {
        let ns = self.pacer.earliest_ns()?;
        Some(self.t0? + Duration::from_nanos(ns.max(0) as u64))
    }

    /// No new picture by the deadline: the slot shows the latest small change
    /// (a cursor that moved) or repeats the last frame, to keep CFR and
    /// keyframes. It takes the timestamp of the slot it fills, never the wall
    /// clock, so it cannot move the grid.
    fn repeat_slot(&mut self) -> Result<Slot, OtomachiError> {
        // Nothing is held, yet the grid goes on as it would.
        if self.cut.cut == Some(Cut::Acquire)
            && let Some(due) = self.pacer.next_due_ns()
        {
            self.pacer.accept(due);
        }
        if self.t0.is_none() || self.held.is_none() {
            return Ok(Slot::Skip);
        }
        let Some(pts) = self.pacer.next_due_ns() else {
            return Ok(Slot::Skip);
        };
        if !self.pacer.accept(pts) {
            return Ok(Slot::Skip);
        }
        if let Some(frame) = self.capture.take_small_change()? {
            self.stats.frames_captured.fetch_add(1, Ordering::Relaxed);
            self.trace(Pacing::Frame, pts, pts);
            self.hold(frame)?;
        } else {
            self.stats.frames_repeated.fetch_add(1, Ordering::Relaxed);
            self.trace(Pacing::Repeat, pts, pts);
        }
        Ok(Slot::Encode(pts))
    }

    /// Records a pacing decision while benchmarking.
    fn trace(&mut self, kind: Pacing, pts: i64, due: i64) {
        if let (Some(base), Some(metrics)) = (self.t0, self.metrics.as_mut()) {
            metrics.pacing(kind, ns_since(base, Instant::now()), pts, due);
        }
    }

    fn on_new_frame(&mut self, frame: CapturedFrame) -> Result<Slot, OtomachiError> {
        self.stats.frames_captured.fetch_add(1, Ordering::Relaxed);
        let base = match self.t0 {
            Some(base) => base,
            None => {
                let base = frame.meta.timestamp;
                self.t0 = Some(base);
                self.audio.set_origin(base);
                base
            }
        };
        let pts = ns_since(base, frame.meta.timestamp);
        match self.backfill(pts)? {
            Backfill::Done => {}
            Backfill::Stop => return Ok(Slot::Stop),
            Backfill::GpuLost => return Ok(Slot::Skip),
        }
        self.accept_frame(frame, pts)
    }

    /// Slots a new frame would jump over show the previous one, which the held
    /// frame (and the capture, on the GPU path) still has.
    fn backfill(&mut self, pts: i64) -> Result<Backfill, OtomachiError> {
        if self.encoder.is_none() || self.held.is_none() {
            return Ok(Backfill::Done);
        }
        let interval = Duration::from_nanos(self.pacer.interval_ns() as u64);
        let filling = Instant::now();
        for _ in 0..MAX_BACKFILL {
            if !can_backfill(self.encode_cost, filling.elapsed(), interval) {
                break;
            }
            let Some(slot) = self.pacer.hole_before(pts) else {
                break;
            };
            if !self.pacer.accept(slot) {
                break;
            }
            self.stamp_held(slot);
            let packets = match self.encode_held(Which::Previous) {
                Ok(Some(packets)) => packets,
                Ok(None) => break,
                Err(EncodeError::Gpu(e)) => {
                    self.leave_failed_gpu_path(&e)?;
                    return Ok(Backfill::GpuLost);
                }
                Err(EncodeError::Fatal(e)) => return Err(e),
            };
            self.stats.frames_encoded.fetch_add(1, Ordering::Relaxed);
            self.stats.frames_repeated.fetch_add(1, Ordering::Relaxed);
            self.trace(Pacing::Backfill, pts, slot);
            if self.emit(packets) == Flow::Stop {
                return Ok(Backfill::Stop);
            }
        }
        Ok(Backfill::Done)
    }

    /// Gives the held frame the timestamp and duration of the slot of `raw_pts`
    /// on the constant-frame-rate grid (strictly increasing).
    pub(super) fn stamp_held(&mut self, raw_pts: i64) {
        let (pts, duration_ns) = self.clock.assign(raw_pts);
        if let Some(held) = self.held.as_mut() {
            held.frame.meta.pts = pts;
            held.frame.meta.duration = Duration::from_nanos(duration_ns.max(1) as u64);
        }
    }

    /// Paces a new frame in and makes it the held one.
    fn accept_frame(&mut self, frame: CapturedFrame, pts: i64) -> Result<Slot, OtomachiError> {
        let (due_before, skipped_before) = (self.pacer.next_due_ns(), self.pacer.skipped_slots());
        let accepted = self.pacer.accept(pts);
        self.stats.skipped_slots.fetch_add(
            self.pacer.skipped_slots() - skipped_before,
            Ordering::Relaxed,
        );
        // More than an interval early: surplus of a faster source, or a frame
        // so late that repeats already filled its slot and the one after.
        if !accepted {
            self.trace(Pacing::Drop, pts, due_before.unwrap_or(pts));
            self.stats.frames_dropped.fetch_add(1, Ordering::Relaxed);
            return Ok(Slot::Skip);
        }
        self.trace(Pacing::Frame, pts, due_before.unwrap_or(pts));
        if self.cut.cut == Some(Cut::Acquire) {
            self.capture.release_gpu_frames();
            return Ok(Slot::Skip);
        }
        self.hold(frame)?;
        // The frame fills slot `due`: never stamp it later than that.
        Ok(Slot::Encode(due_before.map_or(pts, |due| pts.min(due))))
    }

    fn hold(&mut self, frame: CapturedFrame) -> Result<(), OtomachiError> {
        let (w, h) = self
            .capture
            .frame_size()
            .ok_or_else(|| OtomachiError::Capture("missing frame size".into()))?;
        let CapturedFrame { meta, data } = frame;
        // GPU frames carry no pixels; the crop is applied by the video processor.
        let (data, width, height) = if self.capture.gpu_frames() {
            (data, w & !1, h & !1)
        } else {
            crop_bgra_to_even(data, w, h)
        };
        if width == 0 || height == 0 {
            return Err(OtomachiError::Capture(format!(
                "frame too small after even crop: {w}x{h}"
            )));
        }
        let (out_width, out_height) = encoded_size(
            width,
            height,
            self.config.output_resolution,
            self.config.codec,
        );
        let old = self.held.replace(Held {
            frame: CapturedFrame { meta, data },
            width,
            height,
            out_width,
            out_height,
        });
        // The previous frame is fully encoded: hand its pixel buffer back to
        // the capture so it is reused.
        if let Some(old) = old {
            self.capture.recycle_buffer(old.frame.data);
        }
        Ok(())
    }
}

enum Backfill {
    Done,
    Stop,
    /// The GPU path failed and was left; the new frame waits for the next one.
    GpuLost,
}
