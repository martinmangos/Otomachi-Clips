//! Controls the benchmark uses to take the capture apart stage by stage
//! (ADR-044). The app's own recording never calls them.

use super::*;

impl WgcCapture {
    /// Gives every GPU frame back to Windows now: what a capture costs when
    /// nothing keeps or reads its frames.
    pub fn release_gpu_frames(&mut self) {
        if let Some(s) = self.session.as_mut() {
            s.gpu_slot = None;
            s.gpu_prev = None;
            if let Some(frame) = s.small_change.take() {
                let _ = frame.Close();
            }
        }
    }

    /// Asks Windows for one frame each `interval` from now on, whatever
    /// arrives: nearly no capture work while the session stays open.
    pub fn freeze_delivery(&mut self, interval: Duration) {
        let ticks = i64::try_from(interval.as_nanos() / 100).unwrap_or(i64::MAX);
        self.delivery.freeze(ticks);
        if let Some(s) = self.session.as_ref() {
            session::set_update_interval(&s.session, ticks);
        }
    }

    /// Frames Windows has handed to this capture, wanted or not.
    #[must_use]
    pub const fn deliveries(&self) -> u64 {
        self.delivery.total()
    }
}
