//! The Windows pipeline: WGC capture into Media Foundation.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use otomachi_capture::{Capture, CapturedFrame};
use otomachi_capture_win::{
    HighResTimer, WgcCapture, enumerate_monitors, enumerate_windows, listable_windows,
    monitor_models,
};
use otomachi_common::{CaptureSource, OtomachiError};
use otomachi_encoder_win::{EncoderOptions, EncoderSettings, MfVideoEncoder};
use otomachi_ipc::CaptureSourceInfo;
use tokio::sync::mpsc::Sender;
use tracing::{debug, error, info, warn};

use super::{
    CaptureRunner, DynamicSource, PipelineConfig, PipelineEvent, PipelineStats, StatsSnapshot,
    StreamInfo, TaggedEvent, parse_dynamic_source, parse_source,
};

mod audio_link;
mod catalog;
mod cut;
mod encoding;
mod frames;
mod handle;
mod runner;
mod sources;
mod video;

use audio_link::AudioLink;
use handle::{Sink, send};

pub use handle::{PipelineHandle, spawn_pipeline, spawn_pipeline_with_paused};
pub use runner::PipelineRunner;
use sources::validate_source;
pub use sources::{peek_source, real_sources, resolve_source, watch_followed_source};
