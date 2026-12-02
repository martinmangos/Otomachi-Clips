//! [`CaptureRunner`] over the pipeline thread.

use super::*;
use crate::capabilities::Capabilities;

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
    capabilities: Capabilities,
    adapter: Option<otomachi_common::AdapterId>,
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
            capabilities: Capabilities::default(),
            adapter: None,
            paused: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Allows the CPU H.264 encoder for the pipelines started later.
    #[must_use]
    pub fn with_allow_software_encoder(mut self, allow: bool) -> Self {
        self.allow_software_encoder = allow;
        self
    }

    /// Records on `adapter` in the pipelines started later (ADR-054).
    #[must_use]
    pub fn with_adapter(mut self, adapter: Option<otomachi_common::AdapterId>) -> Self {
        self.adapter = adapter;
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
                routes: self.capabilities.routes_for(codec),
                adapter: self.adapter,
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

    fn is_away(&self, source_id: &str) -> bool {
        matches!(
            parse_dynamic_source(source_id),
            Some(DynamicSource::Process(_))
        ) && peek_source(source_id).is_err()
    }

    fn generation(&self) -> u64 {
        self.generation
    }

    fn stop(&mut self) {
        if let Some(mut handle) = self.current.take() {
            handle.stop();
            // What it had still queued belongs to no running pipeline.
            self.generation += 1;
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

    fn set_capabilities(&mut self, capabilities: &Capabilities) {
        self.capabilities = capabilities.clone();
    }

    fn set_adapter(&mut self, adapter: Option<otomachi_common::AdapterId>) {
        self.adapter = adapter;
    }

    fn stats(&self) -> Option<StatsSnapshot> {
        self.current
            .as_ref()
            .map(|handle| handle.stats().snapshot())
    }
}
