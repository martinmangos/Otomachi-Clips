//! Handing a captured frame to the caller: its pixels and timestamps.

use super::*;

impl WgcCapture {
    /// The newest delivery that changed less than a twentieth of the picture,
    /// if none was handed over since: the mouse cursor moving, a spinner in
    /// another window. `next_frame` holds these back (ADR-036); a caller with
    /// a slot to fill and no new picture takes this one instead of repeating.
    /// It is only taken up here.
    ///
    /// # Errors
    /// When the copy fails.
    pub fn take_small_change(&mut self) -> Result<Option<CapturedFrame>, OtomachiError> {
        let Some(frame) = self.session.as_mut().and_then(|s| s.small_change.take()) else {
            return Ok(None);
        };
        let sys_time = frame.SystemRelativeTime().ok().map(|t| t.Duration);
        self.journal.note(Fate::Taken, sys_time);
        self.deliver(frame, sys_time).map(Some)
    }

    /// Takes `frame` up (kept on the GPU, or copied to CPU memory and given
    /// back to Windows) and stamps it.
    pub(super) fn deliver(
        &mut self,
        frame: Direct3D11CaptureFrame,
        sys_time: Option<i64>,
    ) -> Result<CapturedFrame, OtomachiError> {
        let Some(s) = self.session.as_mut() else {
            return Err(cap_err("deliver", "capture not started"));
        };
        let taken = if self.gpu_frames {
            Self::keep_in_slot(s, frame).map(|(w, h)| (w, h, Vec::new(), Duration::ZERO))
        } else {
            let copied = Self::copy_frame(s, &frame, self.spare.take());
            // Return the frame to the pool even when the copy failed.
            let _ = frame.Close();
            copied
        };
        let (w, h, data, copy_time) = taken?;
        self.copy_stats.frames += 1;
        self.copy_stats.total += copy_time;

        let now = Instant::now();
        let first_instant = *self.first_instant.get_or_insert(now);
        // The timestamp is the frame's own capture time (SystemRelativeTime),
        // anchored to the first frame's arrival, not the arrival of this one.
        let (timestamp, pts, duration) = if let Some(t) = sys_time {
            let first = *self.first_system_time.get_or_insert(t);
            let pts = (t - first).max(0) * 100;
            let dur = self.last_system_time.map_or(0, |l| (t - l).max(0) * 100);
            self.last_system_time = Some(t);
            (
                instant_of((first_instant, first), t),
                pts,
                Duration::from_nanos(dur as u64),
            )
        } else {
            (
                now,
                i64::try_from(now.duration_since(first_instant).as_nanos()).unwrap_or(i64::MAX),
                Duration::ZERO,
            )
        };

        self.frame_size = Some((w, h));
        Ok(CapturedFrame {
            meta: FrameMeta::new(timestamp, pts, duration, false),
            data,
        })
    }
}
