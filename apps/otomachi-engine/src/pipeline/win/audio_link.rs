//! The video loop's side of the audio thread (ADR-012): the shared timeline
//! origin, pause state and shutdown.

use super::*;

pub(super) struct AudioLink {
    /// QPC time of the first video frame; `i64::MIN` while there is none.
    origin_ns: Arc<AtomicI64>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl AudioLink {
    /// Starts the audio thread when system audio or the microphone is on.
    pub(super) fn start(config: &PipelineConfig, tx: &Sink, paused: &AtomicBool) -> Self {
        let mut link = Self {
            origin_ns: Arc::new(AtomicI64::new(i64::MIN)),
            stop: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(paused.load(Ordering::SeqCst))),
            worker: None,
        };
        if !(config.audio || config.mic_enabled) {
            return link;
        }
        let sink = tx.clone();
        let stop = Arc::clone(&link.stop);
        let send_audio: Box<dyn FnMut(PipelineEvent) -> bool + Send> =
            Box::new(move |event| send(&sink, event, &stop));
        let spawned = crate::audio::spawn_worker(
            Arc::clone(&link.origin_ns),
            Arc::clone(&link.stop),
            Arc::clone(&link.paused),
            crate::audio::AudioOptions {
                system: config.audio,
                mic: config.mic_enabled,
                mic_device_id: config.mic_device_id.clone(),
            },
            send_audio,
        );
        match spawned {
            Ok(handle) => link.worker = Some(handle),
            Err(e) => warn!("cannot start the audio thread; clips will be video-only: {e}"),
        }
        link
    }

    pub(super) fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
    }

    /// Places audio on the video timeline whose first frame is `first_frame`.
    pub(super) fn set_origin(&self, first_frame: Instant) {
        self.origin_ns
            .store(crate::audio::qpc_origin_of(first_frame), Ordering::SeqCst);
    }

    pub(super) fn clear_origin(&self) {
        self.origin_ns.store(i64::MIN, Ordering::SeqCst);
    }

    /// Stops the audio thread and waits for its last packets.
    pub(super) fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.worker.take()
            && handle.join().is_err()
        {
            warn!("audio thread panicked");
        }
    }
}
