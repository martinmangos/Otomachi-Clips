//! # otomachi-engine
//!
//! The core engine process responsible for coordinating capture, encoding, and muxing.

use otomachi_capture::{Capture, MockCapture};
use otomachi_common::{CaptureSource, EngineConfig, EngineState, OtomachiError};
use otomachi_encoder::{Encoder, MockEncoder};
use otomachi_media::{MockMuxer, Muxer};
use tracing::{error, info, warn};

pub mod app;
mod artifact;
pub mod audio;
pub mod capabilities;
#[cfg(windows)]
mod diagnostics;
pub mod gpu;
pub mod hotkey;
pub mod logging;
pub mod pipeline;
#[cfg(windows)]
mod power;
pub mod previews;
pub mod service;
pub mod sustained;
pub mod thumbnail;

#[cfg(windows)]
pub mod server;

/// The engine controller that manages the capture lifecycle.
pub struct Engine {
    config: EngineConfig,
    state: EngineState,
}

impl Engine {
    /// Creates a new Engine instance.
    pub fn new(config: EngineConfig) -> Self {
        Self {
            config,
            state: EngineState::Stopped,
        }
    }

    /// Returns the current state of the engine.
    pub fn state(&self) -> EngineState {
        self.state
    }

    /// Starts the engine capture loop.
    ///
    /// In a real deployment, this would use hardware-accelerated capture and encoding.
    /// For development on non-Windows platforms, it uses Mock implementations.
    pub async fn run(&mut self) -> Result<(), OtomachiError> {
        info!("Starting engine with config: {:?}", self.config);
        self.state = EngineState::Initializing;

        // In a real Windows implementation, we would select the capture source from the config.
        // On Linux, we use MockCapture for development.
        let mut capture = MockCapture::new(CaptureSource::Monitor {
            id: 0,
            name: "Mock Monitor".to_string(),
        });

        let mut encoder = MockEncoder;
        let mut muxer = MockMuxer::new();

        // Initialize muxer
        muxer.init("output.mp4").await.map_err(|e| {
            error!("Failed to initialize muxer: {}", e);
            e
        })?;

        self.state = EngineState::Ready;
        info!("Engine ready.");

        capture.start().await.map_err(|e| {
            error!("Failed to start capture: {}", e);
            e
        })?;

        self.state = EngineState::Capturing;
        info!("Capture started.");

        // Simulation: capture for 5 seconds
        let capture_duration = std::time::Duration::from_secs(5);
        let start_time = std::time::Instant::now();

        while start_time.elapsed() < capture_duration {
            match capture.next_frame().await {
                Ok(Some(frame)) => {
                    let encoded = encoder.encode_frame(frame).await?;
                    muxer.write_packet(&encoded, 0, 33_000_000).await?;
                }
                Ok(None) => {
                    warn!("Capture source returned None. Ending session.");
                    break;
                }
                Err(e) => {
                    error!("Error during capture loop: {}", e);
                    return Err(e);
                }
            }
        }

        info!("Capture session completed. Finalizing...");

        capture.stop().await.map_err(|e| {
            error!("Failed to stop capture: {}", e);
            e
        })?;

        muxer.finalize().await.map_err(|e| {
            error!("Failed to finalize muxer: {}", e);
            e
        })?;

        self.state = EngineState::Stopped;
        info!("Engine stopped successfully.");

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use otomachi_common::config::EngineConfig;
    use otomachi_common::config::ReplayMode;

    #[tokio::test]
    async fn test_engine_lifecycle() {
        let config = EngineConfig {
            replay_duration_seconds: 60,
            replay_mode: ReplayMode::Ram,
            encoding_resolution: "1920x1080".to_string(),
            target_fps: 60,
            target_bitrate_kbps: 16000,
            quality_preset: "equilibrado".to_string(),
            hotkey_save: "Ctrl+Shift+F9".to_string(),
            performance_governor: otomachi_common::performance::PerformanceGovernor::new(
                70.0, 90.0, 10.0,
            ),
            ..EngineConfig::default()
        };

        let mut engine = Engine::new(config);
        assert_eq!(engine.state(), EngineState::Stopped);

        let result = engine.run().await;
        assert!(result.is_ok());
        assert_eq!(engine.state(), EngineState::Stopped);
    }
}
