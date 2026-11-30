//! MMCSS registration for audio threads.

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
};
use windows::core::w;

/// Registers the current thread in the MMCSS "Audio" task until dropped.
///
/// Honors `OTOMACHI_GPU_PRIORITY=0` (same switch as the video pipeline) to
/// opt out of all scheduling boosts. "Audio" rather than "Pro Audio": the
/// latter reserves up to 30% of CPU for the thread and starves the game.
/// Every failure is logged and non-fatal. Must be dropped on the same thread.
#[must_use]
pub struct AudioThreadPriority {
    mmcss: Option<HANDLE>,
}

impl AudioThreadPriority {
    /// Applies the MMCSS class to the calling thread.
    pub fn acquire() -> Self {
        if std::env::var("OTOMACHI_GPU_PRIORITY").is_ok_and(|v| v == "0") {
            return Self { mmcss: None };
        }
        let mut task_index = 0u32;
        // SAFETY: the task name is a null-terminated wide string and
        // `task_index` is a valid out-pointer used for this call only.
        let handle = unsafe { AvSetMmThreadCharacteristicsW(w!("Audio"), &mut task_index) }.ok();
        if handle.is_none() {
            tracing::warn!("could not set MMCSS 'Audio' class; continuing");
        }
        Self { mmcss: handle }
    }
}

impl Drop for AudioThreadPriority {
    fn drop(&mut self) {
        if let Some(handle) = self.mmcss.take() {
            // SAFETY: `handle` came from AvSetMmThreadCharacteristicsW on this
            // thread and has not been reverted yet.
            if let Err(e) = unsafe { AvRevertMmThreadCharacteristics(handle) } {
                tracing::warn!(error = %e, "could not revert MMCSS Audio class");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquire_and_drop_on_a_thread_does_not_panic() {
        std::thread::spawn(|| {
            let _guard = AudioThreadPriority::acquire();
        })
        .join()
        .expect("thread panicked");
    }
}
