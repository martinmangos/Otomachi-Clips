//! Walks the route ladder for the capture adapter and opens the first route
//! that really encodes (ADR-031).

use otomachi_common::{Codec, OtomachiError};

use super::session::Session;
use super::trial;
use crate::adapter::Adapter;
use crate::inventory::{Candidate, Query, candidates};
use crate::ladder::{Attempt, Route, first_working, plan};
use crate::settings::{EncoderOptions, EncoderSettings, codec_label};
use crate::system::windows_build;

/// A route that was tried and failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    /// Friendly name of the MFT.
    pub backend: String,
    /// Route that was tried.
    pub route: Route,
    /// Why it failed, with the HRESULT when there is one.
    pub error: String,
}

/// The route in use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveRoute {
    /// Friendly name of the MFT.
    pub backend: String,
    /// How frames reach it.
    pub route: Route,
    /// Adapter of the capture device, when one was given.
    pub adapter: Option<Adapter>,
    /// Routes ranked above this one that failed.
    pub rejected: Vec<Rejection>,
}

/// Hardware candidates split into those Windows lists for `adapter` and the rest.
pub(crate) fn hardware_candidates(
    codec: Codec,
    adapter: Option<&Adapter>,
) -> (Vec<Candidate>, Vec<Candidate>) {
    let same = adapter.map_or_else(Vec::new, |a| {
        candidates(codec, Query::HardwareOn(a.luid)).unwrap_or_else(|error| {
            tracing::warn!(%error, adapter = %a, "MFTEnum2 failed; using the global list");
            Vec::new()
        })
    });
    let mut others = candidates(codec, Query::Hardware).unwrap_or_else(|error| {
        tracing::warn!(%error, "hardware MFT enumeration failed");
        Vec::new()
    });
    others.retain(|c| !same.iter().any(|s| s.same_mft(c)));
    (same, others)
}

/// The candidates of every level for `settings` under `options`.
pub(crate) fn ladder_for(
    settings: &EncoderSettings,
    options: &EncoderOptions,
    adapter: Option<&Adapter>,
) -> Vec<Attempt<Candidate>> {
    let codec = settings.codec;
    // HEVC and AV1 have no software encoder: they always need hardware.
    let (same, others) = if options.hardware || codec != Codec::H264 {
        hardware_candidates(codec, adapter)
    } else {
        (Vec::new(), Vec::new())
    };
    let software = if codec == Codec::H264 && options.software {
        candidates(codec, Query::Software).unwrap_or_else(|error| {
            tracing::warn!(%error, "software MFT enumeration failed");
            Vec::new()
        })
    } else {
        Vec::new()
    };
    let textures = options.textures && options.device.is_some();
    options
        .preference
        .apply(plan(&same, &others, &software, textures), |c| &c.name)
}

/// Trial on one instance, then a clean one for the real stream.
pub(crate) fn open_attempt(
    attempt: &Attempt<Candidate>,
    settings: EncoderSettings,
    options: &EncoderOptions,
) -> Result<Session, OtomachiError> {
    let device = options.device.as_ref();
    let open = || Session::open(&attempt.candidate, attempt.route, settings, device);
    trial::run(&mut open()?, device)?;
    open()
}

/// Why nothing could be opened, in terms the user can act on.
fn no_route_error(codec: Codec, software_allowed: bool, rejected: &[Rejection]) -> OtomachiError {
    let label = codec_label(codec);
    let last = rejected
        .last()
        .map(|r| format!(" (last: {}, {}: {})", r.backend, r.route, r.error))
        .unwrap_or_default();
    let reason = if codec != Codec::H264 {
        format!("no usable hardware {label} encoder (there is no software {label} encoder)")
    } else if software_allowed {
        "no usable H.264 encoder".to_string()
    } else {
        "no usable hardware H.264 encoder, and the software encoder is disabled: enable \
         allow_software_encoder (or run the engine with --allow-software-encoder)"
            .to_string()
    };
    OtomachiError::Unsupported(format!("{reason}{last}"))
}

/// Opens the best route that works.
pub(super) fn open_best(
    settings: EncoderSettings,
    options: &EncoderOptions,
) -> Result<(Session, ActiveRoute), OtomachiError> {
    let adapter = options.device.as_ref().and_then(|device| {
        Adapter::of_device(device)
            .map_err(|error| tracing::warn!(%error, "cannot identify the capture adapter"))
            .ok()
    });
    let codec = codec_label(settings.codec);
    let mut rejected = Vec::new();
    let opened = first_working(
        ladder_for(&settings, options, adapter.as_ref()),
        |attempt| open_attempt(attempt, settings, options),
        |attempt, error| {
            tracing::warn!(
                mft = %attempt.candidate.name,
                route = %attempt.route,
                capture_adapter_mft = attempt.same_adapter,
                codec,
                %error,
                "encoder route rejected"
            );
            rejected.push(Rejection {
                backend: attempt.candidate.name.clone(),
                route: attempt.route,
                error: error.to_string(),
            });
        },
    );
    let Some((session, attempt)) = opened else {
        return Err(no_route_error(settings.codec, options.software, &rejected));
    };
    tracing::info!(
        backend = %attempt.candidate.name,
        route = %attempt.route,
        codec,
        width = settings.width,
        height = settings.height,
        fps = settings.fps,
        bitrate_kbps = settings.bitrate_kbps,
        adapter = %adapter.as_ref().map_or_else(|| "none".to_string(), ToString::to_string),
        windows = %windows_build(),
        "video encoder ready"
    );
    let active = ActiveRoute {
        backend: attempt.candidate.name,
        route: attempt.route,
        adapter,
        rejected,
    };
    Ok((session, active))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_software_is_explained() {
        let error = no_route_error(Codec::H264, false, &[]).to_string();
        assert!(error.contains("allow_software_encoder"), "{error}");
        let error = no_route_error(Codec::Av1, true, &[]).to_string();
        assert!(error.contains("no software AV1 encoder"), "{error}");
    }

    #[test]
    fn the_last_rejection_is_reported() {
        let rejected = [Rejection {
            backend: "X".into(),
            route: Route::HardwareTexture,
            error: "0x8000FFFF".into(),
        }];
        let error = no_route_error(Codec::H264, true, &rejected).to_string();
        assert!(error.contains("0x8000FFFF") && error.contains("D3D11 texture"));
    }
}
