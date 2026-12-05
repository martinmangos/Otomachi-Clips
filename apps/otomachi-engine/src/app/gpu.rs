//! This engine's part in the GPU choice (ADR-053, ADR-054): where it runs, what
//! it may do about it, what the app is told, and the watcher that moves the
//! recording.

use std::sync::Arc;

use otomachi_common::{AdapterId, GpuPreference};
use otomachi_encoder_win::{Adapter, GpuPair, gpu_pair, video_device};
use otomachi_ipc::CaptureGpu;
use tokio::sync::Mutex;
use tracing::{info, warn};

use super::args::Args;
use crate::gpu::decide::forced;
use crate::gpu::observe::Adapters;
use crate::gpu::watch::{Cards, Reach, Setup, watch};
use crate::gpu::{EXIT_HIGH_PERFORMANCE_FAILED, Role};
use crate::service::EngineService;

/// What a supervised or free-standing engine knows about itself.
pub(super) struct Chosen {
    setup: Setup,
}

fn identify() -> Option<(GpuPair, Adapter)> {
    let pair = gpu_pair().ok()??;
    let own = Adapter::of_device(&video_device(None).ok()?).ok()?;
    Some((pair, own))
}

/// The adapter `--capture-adapter` names; `None` for `default`. Never guessed:
/// an adapter this PC does not have is an error.
pub(super) fn explicit_adapter(choice: &str) -> Result<Option<AdapterId>, String> {
    let pair = gpu_pair()
        .map_err(|e| e.to_string())?
        .ok_or("this PC has one GPU to choose from")?;
    Ok(match choice {
        "power-saving" => Some(pair.power_saving.luid.into()),
        "high-performance" => Some(pair.high_performance.luid.into()),
        _ => None,
    })
}

fn failed_high_performance(args: &Args) -> Result<Option<Chosen>, u8> {
    match args.gpu_role {
        Some(Role::HighPerformance) => Err(EXIT_HIGH_PERFORMANCE_FAILED),
        _ => Ok(None),
    }
}

/// Checks the engine before it records, and says which GPU it records on from
/// the start. `Err` is the code to end with right away; `Ok(None)` is an engine
/// with nothing to choose: one GPU, or a GPU it cannot leave.
pub(super) fn choose(args: &Args, preference: GpuPreference) -> Result<Option<Chosen>, u8> {
    // The simulated ticker produces packets without a capture device. It
    // must not start a watcher that treats missing hardware frames as a failure.
    // Runs pinned to an explicit adapter likewise stay outside the watcher.
    if args.simulated || args.capture_adapter.is_some() {
        return Ok(None);
    }
    let blocked = args.gpu_blocked.is_some();
    if let Some(why) = &args.gpu_blocked {
        warn!(why = %why, "not using the high-performance GPU: its recorder failed");
    }
    let Some((pair, own)) = identify() else {
        warn!("cannot tell this PC's GPUs apart");
        return failed_high_performance(args);
    };
    let native = if own.luid == pair.high_performance.luid {
        Role::HighPerformance
    } else if own.luid == pair.power_saving.luid {
        Role::PowerSaving
    } else {
        warn!(adapter = %own, "this process runs on neither of the two GPUs Windows names");
        return failed_high_performance(args);
    };
    // The driver may not honour the request this build makes.
    if args.gpu_role == Some(Role::HighPerformance) && native != Role::HighPerformance {
        warn!(adapter = %own, "asked for the high-performance GPU and did not get it");
        return Err(EXIT_HIGH_PERFORMANCE_FAILED);
    }
    let supervised = args.gpu_role.is_some();
    // From the integrated GPU, with nobody to start the other build, there is
    // nowhere to go.
    if native == Role::PowerSaving && !supervised {
        return Ok(None);
    }
    let mut setup = Setup {
        native,
        start: native,
        supervised,
        blocked,
        automatic: !args.no_gpu_switching,
        counters: Adapters {
            high_performance: pair.high_performance.luid.counter_name(),
            power_saving: pair.power_saving.luid.counter_name(),
        },
        cards: Cards {
            power_saving: pair.power_saving.luid.into(),
            high_performance: pair.high_performance.luid.into(),
            power_saving_name: pair.power_saving.name.clone(),
            high_performance_name: pair.high_performance.name.clone(),
        },
    };
    // What the user chose decides where it starts.
    if let Some(role) = forced(preference, blocked).filter(|role| *role != native) {
        match setup.reach(role, false) {
            Reach::InProcess => setup.start = role,
            Reach::Handover => {
                info!(choice = preference.as_str(), "starting on the chosen GPU");
                return Err(role.exit_code());
            }
            Reach::No => {}
        }
    }
    info!(
        role = setup.start.as_arg(),
        native = setup.native.as_arg(),
        supervised,
        adapter = %own,
        "recording GPU"
    );
    Ok(Some(Chosen { setup }))
}

impl Chosen {
    pub(super) fn describe_to(&self, service: &mut EngineService) {
        service.set_capture_gpu(CaptureGpu {
            name: self.setup.cards_name().to_string(),
            high_performance: self.setup.start == Role::HighPerformance,
            high_performance_failed: self.setup.blocked,
        });
    }

    /// The adapter to record on from the start; `None`: this process's own.
    pub(super) fn initial_adapter(&self) -> Option<AdapterId> {
        self.setup.adapter_for(self.setup.start)
    }
}

/// Ends with the code to hand over with; never, when nothing here asks for it.
pub(super) async fn handover(chosen: Option<Chosen>, service: Arc<Mutex<EngineService>>) -> u8 {
    match chosen {
        Some(chosen) => watch(service, chosen.setup).await,
        None => std::future::pending().await,
    }
}
