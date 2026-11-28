//! What every encoder route does on this PC (ADR-031). Testers run it on their
//! own hardware: one GPU working says nothing about another. Only synthetic
//! frames are used; the screen is never captured.

mod report;

use std::time::Duration;

use otomachi_common::{Codec, OtomachiError};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;

use crate::adapter::{Adapter, dxgi_adapters, list_adapters, video_device};
use crate::encoder::{ladder_for, open_attempt};
use crate::hints::d3d12_encode_codecs;
use crate::inventory::{Candidate, list_video_encoders};
use crate::ladder::Attempt;
use crate::measure::measure;
use crate::mf::MfRuntime;
use crate::settings::{EncoderOptions, EncoderSettings};
use crate::system::windows_build;

pub use report::{CodecReport, DeviceReport, Report, RouteReport};

/// What to measure.
#[derive(Debug, Clone, Copy)]
pub struct DiagnoseOptions {
    /// Frame width.
    pub width: u32,
    /// Frame height.
    pub height: u32,
    /// Frame rate the routes must sustain.
    pub fps: u32,
    /// Target bitrate in kbit/s.
    pub bitrate_kbps: u32,
    /// Longest throughput measurement of one route.
    pub measure_for: Duration,
}

impl Default for DiagnoseOptions {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 16_000,
            measure_for: Duration::from_secs(2),
        }
    }
}

fn route_report(
    attempt: &Attempt<Candidate>,
    settings: EncoderSettings,
    encoder: &EncoderOptions,
    device: &ID3D11Device,
    options: &DiagnoseOptions,
) -> RouteReport {
    let mut declared = None;
    let result = open_attempt(attempt, settings, encoder).and_then(|mut session| {
        declared = session.declared_macroblock_rate();
        measure(&mut session, device, options.measure_for)
    });
    RouteReport {
        backend: attempt.candidate.name.clone(),
        route: attempt.route,
        listed_for_adapter: attempt.same_adapter,
        declared_macroblock_rate: declared,
        result: result.map_err(|e| e.to_string()),
    }
}

fn device_report(adapter: &Adapter, codec: Codec, options: &DiagnoseOptions) -> DeviceReport {
    let settings = EncoderSettings {
        width: options.width,
        height: options.height,
        fps: options.fps,
        bitrate_kbps: options.bitrate_kbps,
        gop_frames: options.fps,
        codec,
    };
    let device = match video_device(Some(adapter.luid)) {
        Ok(device) => device,
        Err(e) => {
            return DeviceReport {
                adapter: adapter.clone(),
                error: Some(e.to_string()),
                routes: Vec::new(),
            };
        }
    };
    let encoder = EncoderOptions {
        device: Some(device.clone()),
        ..EncoderOptions::default()
    };
    let routes = ladder_for(&settings, &encoder, Some(adapter))
        .iter()
        .map(|attempt| route_report(attempt, settings, &encoder, &device, options))
        .collect();
    DeviceReport {
        adapter: adapter.clone(),
        error: None,
        routes,
    }
}

/// Tries every route of every codec with a device on each adapter. Each route
/// gets a startup trial and a throughput measurement. Takes about a minute on a
/// two-GPU laptop.
///
/// # Errors
/// When Media Foundation or DXGI cannot start; failing routes are part of the
/// report, not errors.
pub fn diagnose(options: &DiagnoseOptions) -> Result<Report, OtomachiError> {
    let _mf = MfRuntime::start()?;
    let adapters = list_adapters()?;
    let declared_codecs = dxgi_adapters()?
        .iter()
        .map(|(_, handle)| d3d12_encode_codecs(handle))
        .collect();
    let default_adapter = video_device(None).and_then(|d| Adapter::of_device(&d)).ok();
    let mut codecs = Vec::new();
    for codec in [Codec::H264, Codec::Hevc, Codec::Av1] {
        codecs.push(CodecReport {
            codec,
            registered: list_video_encoders(codec)?,
            devices: adapters
                .iter()
                .map(|a| device_report(a, codec, options))
                .collect(),
        });
    }
    Ok(Report {
        windows: windows_build(),
        options: *options,
        adapters,
        declared_codecs,
        default_adapter,
        codecs,
    })
}
