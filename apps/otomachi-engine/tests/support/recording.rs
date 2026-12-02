//! A real recording on monitor 0, shared by the end-to-end tests.

#![allow(
    dead_code,
    reason = "each test binary that includes this uses a different part of it"
)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use otomachi_common::{EngineConfig, OutputResolution};
use otomachi_engine::pipeline::{
    PipelineConfig, PipelineEvent, PipelineHandle, PipelineStats, TaggedEvent, parse_source,
    resolve_source, spawn_pipeline,
};
use otomachi_engine::service::EngineService;
use tokio::sync::mpsc::Receiver;

/// What the pipeline has sent so far.
#[derive(Debug, Default)]
pub struct Counts {
    pub video: usize,
    pub audio: usize,
    pub audio_stream: bool,
    /// `Stream` events received.
    pub streams: usize,
    /// Size of the last stream.
    pub resolution: Option<(u32, u32)>,
    /// Timestamps of the video packets, in order.
    pub pts: Vec<i64>,
}

impl Counts {
    fn observe(&mut self, event: &PipelineEvent) {
        match event {
            PipelineEvent::Packet(p) => {
                self.video += 1;
                self.pts.push(p.pts_ns);
            }
            PipelineEvent::Stream(info) => {
                self.streams += 1;
                self.resolution = Some((info.width, info.height));
            }
            PipelineEvent::AudioStream(_) => self.audio_stream = true,
            PipelineEvent::Audio(_) => self.audio += 1,
            PipelineEvent::Thumbnail(_) | PipelineEvent::Warning(_) | PipelineEvent::Fatal(_) => {}
        }
    }
}

/// An engine service recording monitor 0 through the real pipeline.
pub struct Recording {
    pub service: EngineService,
    pub counts: Counts,
    handle: PipelineHandle,
    events: Receiver<TaggedEvent>,
    pub dir: tempfile::TempDir,
}

impl Recording {
    /// Starts recording; `adjust` changes the default pipeline settings (video
    /// only, native size, hardware encoder, the config's codec). `None`, after
    /// saying why, when there is no monitor to capture.
    pub fn start(config: EngineConfig, adjust: impl FnOnce(&mut PipelineConfig)) -> Option<Self> {
        let dir = tempfile::tempdir().unwrap();
        let (fps, bitrate_kbps, codec) = (
            config.target_fps,
            config.target_bitrate_kbps,
            config.video_codec,
        );
        let mut service = EngineService::new(config, dir.path()).unwrap();
        service.set_real_pipeline("monitor:0");
        service.start_replay().unwrap();
        let Ok(source) = resolve_source(parse_source("monitor:0").unwrap()) else {
            eprintln!("SKIP: monitor:0 unavailable");
            return None;
        };
        let mut settings = PipelineConfig {
            routes: Default::default(),
            source,
            fps,
            bitrate_kbps,
            audio: false,
            mic_enabled: false,
            mic_device_id: None,
            output_resolution: OutputResolution::Native,
            allow_software_encoder: false,
            codec,
            adapter: None,
        };
        adjust(&mut settings);
        let (sender, events) = tokio::sync::mpsc::channel(512);
        Some(Self {
            service,
            counts: Counts::default(),
            handle: spawn_pipeline(settings, sender, 1),
            events,
            dir,
        })
    }

    pub fn stats(&self) -> Arc<PipelineStats> {
        self.handle.stats()
    }

    fn apply(&mut self, event: PipelineEvent) {
        self.counts.observe(&event);
        self.service.handle_pipeline_event(event);
    }

    /// Feeds events to the service for `limit`, or until `done` holds. `false`,
    /// after saying why, when the pipeline is unavailable on this PC.
    ///
    /// # Panics
    /// If the pipeline fails after producing video.
    pub async fn record(&mut self, limit: Duration, done: impl Fn(&Counts) -> bool) -> bool {
        let deadline = Instant::now() + limit;
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            if done(&self.counts) {
                break;
            }
            let next = async { self.events.recv().await.map(|(_, event)| event) };
            match tokio::time::timeout(remaining, next).await {
                Ok(Some(PipelineEvent::Fatal(message))) => return self.unavailable(&message),
                Ok(Some(event)) => self.apply(event),
                Ok(None) | Err(_) => break,
            }
        }
        true
    }

    fn unavailable(&mut self, message: &str) -> bool {
        self.handle.stop();
        assert!(
            self.counts.video == 0,
            "pipeline failed after {} packets: {message}",
            self.counts.video
        );
        eprintln!("SKIP: real pipeline unavailable: {message}");
        false
    }

    /// Stops the pipeline and applies what it queued before stopping.
    pub fn stop(&mut self) {
        self.handle.stop();
        while let Ok((_, event)) = self.events.try_recv() {
            self.apply(event);
        }
    }

    /// True on CI without frames: a headless runner cannot be told apart from
    /// a bug. Elsewhere, no frames fails the test.
    ///
    /// # Panics
    /// Outside CI, if no video packet arrived.
    pub fn headless(&self) -> bool {
        if self.counts.video == 0 && std::env::var_os("CI").is_some() {
            eprintln!("SKIP: no frames captured on CI (headless session)");
            return true;
        }
        assert!(self.counts.video > 0, "no video packets");
        false
    }
}

/// Seconds to record: `OTOMACHI_IT_SECS`, else `default`.
pub fn capture_seconds(default: u64) -> u64 {
    std::env::var("OTOMACHI_IT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}
