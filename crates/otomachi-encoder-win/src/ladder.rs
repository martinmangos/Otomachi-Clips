//! The order in which encoder routes are tried (ADR-031). Pure: no Media
//! Foundation here, so the policy is tested without any GPU.

use std::fmt;

/// How frames reach the encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Hardware MFT fed with NV12 textures of the capture device.
    HardwareTexture,
    /// Hardware MFT fed with NV12 in system memory.
    HardwareMemory,
    /// Microsoft software H.264 encoder.
    Software,
}

impl Route {
    /// Whether a hardware MFT does the encoding.
    #[must_use]
    pub const fn is_hardware(self) -> bool {
        !matches!(self, Self::Software)
    }
}

impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::HardwareTexture => "hardware, D3D11 texture",
            Self::HardwareMemory => "hardware, NV12 in system memory",
            Self::Software => "software",
        })
    }
}

/// A route of one MFT, as stored between runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteId {
    /// Friendly name of the MFT.
    pub backend: String,
    /// How frames reach it.
    pub route: Route,
}

/// What earlier measurements on this PC say about the ladder (ADR-033).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoutePreference {
    /// Tried first: it was measured as the best one.
    pub first: Option<RouteId>,
    /// Never tried: these closed the process that probed them.
    pub skip: Vec<RouteId>,
}

impl RoutePreference {
    /// `attempts` without the skipped routes and with the preferred one first.
    /// The rest keep their order, so a stale preference only costs one trial.
    pub(crate) fn apply<C>(
        &self,
        attempts: Vec<Attempt<C>>,
        backend: impl Fn(&C) -> &str,
    ) -> Vec<Attempt<C>> {
        let is = |a: &Attempt<C>, id: &RouteId| {
            a.route == id.route && backend(&a.candidate) == id.backend
        };
        let mut kept: Vec<Attempt<C>> = attempts
            .into_iter()
            .filter(|a| !self.skip.iter().any(|id| is(a, id)))
            .collect();
        if let Some(first) = &self.first {
            kept.sort_by_key(|a| !is(a, first));
        }
        kept
    }
}

/// One thing to try.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Attempt<C> {
    pub(crate) route: Route,
    pub(crate) candidate: C,
    /// Windows lists this candidate for the capture adapter.
    pub(crate) same_adapter: bool,
}

/// Builds the ladder: every candidate of a level before the next level.
///
/// 1. Textures, capture adapter first, then the rest: the adapter filter only
///    ranks, and a candidate that really encodes the capture's textures is
///    compatible wherever Windows listed it.
/// 2. System memory on the capture adapter.
/// 3. System memory on any other hardware.
/// 4. Software.
pub(crate) fn plan<C: Clone>(
    same_adapter: &[C],
    others: &[C],
    software: &[C],
    textures: bool,
) -> Vec<Attempt<C>> {
    let hardware: Vec<(&C, bool)> = same_adapter
        .iter()
        .map(|c| (c, true))
        .chain(others.iter().map(|c| (c, false)))
        .collect();
    let routes: &[Route] = if textures {
        &[Route::HardwareTexture, Route::HardwareMemory]
    } else {
        &[Route::HardwareMemory]
    };
    let attempt = |route, candidate: &C, same_adapter| Attempt {
        route,
        candidate: candidate.clone(),
        same_adapter,
    };
    routes
        .iter()
        .flat_map(|&route| {
            hardware
                .iter()
                .map(move |&(c, same)| attempt(route, c, same))
        })
        .chain(software.iter().map(|c| attempt(Route::Software, c, false)))
        .collect()
}

/// Tries `attempts` in order until `open` succeeds. Every failure is reported
/// to `rejected` once.
pub(crate) fn first_working<C, T, E>(
    attempts: Vec<Attempt<C>>,
    mut open: impl FnMut(&Attempt<C>) -> Result<T, E>,
    mut rejected: impl FnMut(&Attempt<C>, E),
) -> Option<(T, Attempt<C>)> {
    for attempt in attempts {
        match open(&attempt) {
            Ok(opened) => return Some((opened, attempt)),
            Err(error) => rejected(&attempt, error),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routes(attempts: &[Attempt<&'static str>]) -> Vec<(Route, &'static str)> {
        attempts.iter().map(|a| (a.route, a.candidate)).collect()
    }

    #[test]
    fn each_level_is_exhausted_before_the_next() {
        use Route::{HardwareMemory as Memory, HardwareTexture as Texture, Software};
        let ladder = plan(&["igpu"], &["dgpu"], &["cpu"], true);
        assert_eq!(
            routes(&ladder),
            [
                (Texture, "igpu"),
                (Texture, "dgpu"),
                (Memory, "igpu"),
                (Memory, "dgpu"),
                (Software, "cpu"),
            ]
        );
        assert!(ladder[0].same_adapter && !ladder[1].same_adapter);
    }

    #[test]
    fn without_textures_the_ladder_starts_in_system_memory() {
        let ladder = plan(&["a"], &[], &[], false);
        assert_eq!(routes(&ladder), [(Route::HardwareMemory, "a")]);
    }

    #[test]
    fn a_memory_only_candidate_yields_to_a_texture_capable_one() {
        // "first" only works through system memory; "second" takes textures.
        let works = |a: &Attempt<&str>| match (a.candidate, a.route) {
            ("first", Route::HardwareMemory) | ("second", _) => Ok(()),
            _ => Err("no textures"),
        };
        let mut rejected = Vec::new();
        let chosen = first_working(plan(&["first", "second"], &[], &[], true), works, |a, e| {
            rejected.push((a.candidate, a.route, e))
        });
        let (_, attempt) = chosen.expect("a route works");
        assert_eq!(
            (attempt.candidate, attempt.route),
            ("second", Route::HardwareTexture)
        );
        assert_eq!(rejected, [("first", Route::HardwareTexture, "no textures")]);
    }

    #[test]
    fn software_is_reached_only_when_every_hardware_route_fails() {
        let mut tried = Vec::new();
        let chosen = first_working(
            plan(&["a"], &["b"], &["cpu"], true),
            |a| {
                tried.push(a.route);
                if a.route == Route::Software {
                    Ok(())
                } else {
                    Err(())
                }
            },
            |_, ()| {},
        );
        assert!(chosen.is_some_and(|(_, a)| a.candidate == "cpu"));
        assert_eq!(tried.len(), 5);
    }

    #[test]
    fn the_preference_reorders_and_skips_without_touching_the_rest() {
        use Route::{HardwareMemory as Memory, HardwareTexture as Texture};
        let id = |backend: &str, route| RouteId {
            backend: backend.into(),
            route,
        };
        let preference = RoutePreference {
            first: Some(id("b", Memory)),
            skip: vec![id("a", Texture)],
        };
        let ladder = preference.apply(plan(&["a", "b"], &[], &[], true), |c| c);
        assert_eq!(
            routes(&ladder),
            [(Memory, "b"), (Texture, "b"), (Memory, "a")]
        );
        let unchanged = RoutePreference::default().apply(plan(&["a"], &[], &[], true), |c| c);
        assert_eq!(unchanged, plan(&["a"], &[], &[], true));
    }

    #[test]
    fn nothing_works_reports_every_attempt() {
        let mut count = 0;
        let chosen = first_working(
            plan(&["a"], &["b"], &[], true),
            |_| Err::<(), _>(()),
            |_, ()| count += 1,
        );
        assert!(chosen.is_none());
        assert_eq!(count, 4);
    }
}
