//! The pipeline thread and its output channel.

use super::*;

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
pub(super) struct Sink {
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
    let (t_stop, t_paused, t_stats) = (Arc::clone(&stop), Arc::clone(&paused), Arc::clone(&stats));
    let sink = Sink {
        sender: tx,
        generation,
    };
    let join = std::thread::Builder::new()
        .name("otomachi-pipeline".into())
        .spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                super::video::run_pipeline(&config, &sink, &t_stop, &t_paused, &t_stats)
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
pub(super) fn send(tx: &Sink, event: PipelineEvent, stop: &AtomicBool) -> bool {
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
