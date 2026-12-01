//! This engine's part in the GPU choice (ADR-053): whether it may record at
//! all as it was started, what the app is told, and the watcher that says when
//! to hand over.

use std::sync::Arc;

use otomachi_common::GpuPreference;
use otomachi_encoder_win::{Adapter, GpuPair, gpu_pair, video_device};
use otomachi_ipc::CaptureGpu;
use tokio::sync::Mutex;
use tracing::{info, warn};

use super::args::Args;
use crate::gpu::decide::forced;
use crate::gpu::observe::Adapters;
use crate::gpu::watch::{Setup, watch};
use crate::gpu::{EXIT_HIGH_PERFORMANCE_FAILED, Role};
use crate::service::EngineService;

/// What a supervised engine knows about itself.
pub(super) struct Chosen {
    setup: Setup,
    status: CaptureGpu,
}

fn identify() -> Option<(GpuPair, Adapter)> {
    let pair = gpu_pair().ok()??;
    let own = Adapter::of_device(&video_device(None).ok()?).ok()?;
    Some((pair, own))
}

/// Checks a supervised engine before it records. `Err` is the code to end with
/// right away; `Ok(None)` is an engine nobody supervises.
pub(super) fn choose(args: &Args, preference: GpuPreference) -> Result<Option<Chosen>, u8> {
    let Some(role) = args.gpu_role else {
        return Ok(None);
    };
    let blocked = args.gpu_blocked.is_some();
    if let Some(why) = &args.gpu_blocked {
        warn!(why = %why, "not using the high-performance GPU: its recorder failed");
    }
    let Some((pair, own)) = identify() else {
        warn!("cannot tell this PC's GPUs apart");
        return match role {
            Role::HighPerformance => Err(EXIT_HIGH_PERFORMANCE_FAILED),
            Role::PowerSaving => Ok(None),
        };
    };
    // The driver may not honour the request this build makes.
    if role == Role::HighPerformance && own.luid != pair.high_performance.luid {
        warn!(adapter = %own, "asked for the high-performance GPU and did not get it");
        return Err(EXIT_HIGH_PERFORMANCE_FAILED);
    }
    if let Some(chosen) = forced(preference, blocked).filter(|wanted| *wanted != role) {
        info!(choice = preference.as_str(), "starting on the chosen GPU");
        return Err(chosen.exit_code());
    }
    info!(role = role.as_arg(), adapter = %own, "recording GPU");
    Ok(Some(Chosen {
        status: CaptureGpu {
            name: own.name,
            high_performance: role == Role::HighPerformance,
            high_performance_failed: blocked,
        },
        setup: Setup {
            role,
            blocked,
            adapters: Adapters {
                high_performance: pair.high_performance.luid.counter_name(),
                power_saving: pair.power_saving.luid.counter_name(),
            },
        },
    }))
}

impl Chosen {
    pub(super) fn describe_to(&self, service: &mut EngineService) {
        service.set_capture_gpu(self.status.clone());
    }
}

/// Ends with the code to hand over with; never, when nobody supervises.
pub(super) async fn handover(chosen: Option<Chosen>, service: Arc<Mutex<EngineService>>) -> u8 {
    match chosen {
        Some(chosen) => watch(service, chosen.setup).await,
        None => std::future::pending().await,
    }
}
