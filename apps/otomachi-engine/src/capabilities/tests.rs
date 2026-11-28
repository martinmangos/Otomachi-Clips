//! The probe's bookkeeping and its cache. No GPU needed.

use otomachi_common::Codec;

use super::*;

fn route(backend: &str, route: RouteKind) -> StoredRoute {
    StoredRoute {
        backend: backend.into(),
        route,
    }
}

fn record(codec: &str, best: Option<StoredRoute>) -> CodecRecord {
    CodecRecord {
        codec: codec.into(),
        pixels_per_second: best.as_ref().map(|_| 600_000_000),
        error: best.is_none().then(|| "nothing works".into()),
        best,
    }
}

#[test]
fn the_plan_of_a_codec_has_its_best_route_and_only_its_crashes() {
    let capabilities = Capabilities {
        codecs: vec![record("h264", Some(route("a", RouteKind::Texture)))],
        crashed: vec![
            CrashedRoute {
                codec: "h264".into(),
                route: route("bad", RouteKind::Texture),
            },
            CrashedRoute {
                codec: "av1".into(),
                route: route("other", RouteKind::Memory),
            },
        ],
    };
    let plan = capabilities.routes_for(Codec::H264);
    assert_eq!(plan.first, Some(route("a", RouteKind::Texture)));
    assert_eq!(plan.skip, [route("bad", RouteKind::Texture)]);
    assert_eq!(capabilities.routes_for(Codec::Hevc), RoutePlan::default());
}

#[cfg(windows)]
mod collector {
    use super::super::parent::Collector;
    use super::super::protocol::ProbeLine;
    use super::*;

    fn trying(codec: &str, backend: &str) -> ProbeLine {
        ProbeLine::Trying {
            codec: codec.into(),
            route: route(backend, RouteKind::Texture),
        }
    }

    #[test]
    fn a_crash_skips_that_route_and_keeps_what_was_measured() {
        let mut collector = Collector::new();
        collector.line(trying("h264", "a"));
        collector.line(ProbeLine::Codec(record("h264", None)));
        collector.line(trying("hevc", "crashes"));
        collector.process_ended();
        let request = collector.request();
        assert_eq!(request.codecs, ["hevc", "av1"]);
        assert_eq!(request.skip.len(), 1);
        assert_eq!(request.skip[0].route.backend, "crashes");
        assert!(!collector.done());
        collector.line(ProbeLine::Codec(record("hevc", None)));
        collector.line(ProbeLine::Codec(record("av1", None)));
        let result = collector.into_result().expect("every codec done");
        assert_eq!(result.codecs.len(), 3);
        assert_eq!(result.crashed.len(), 1);
    }

    #[test]
    fn a_process_that_dies_before_any_route_gives_up_that_codec() {
        let mut collector = Collector::new();
        collector.process_ended();
        assert_eq!(collector.request().codecs, ["hevc", "av1"]);
        collector.process_ended();
        collector.process_ended();
        let result = collector.into_result().expect("nothing left");
        assert!(result.codecs.iter().all(|r| r.error.is_some()));
    }

    #[test]
    fn an_unfinished_probe_has_no_result() {
        assert!(Collector::new().into_result().is_none());
    }
}

#[test]
fn the_cache_is_valid_only_for_the_same_drivers_and_versions() {
    let dir = tempfile::tempdir().unwrap();
    let path = store::path_beside(&dir.path().join("config.toml"));
    let key = store::Key {
        app: "1".into(),
        windows: "10.0.26200".into(),
        adapters: vec!["8086:A788 31.0.101.1".into()],
        capture: "8086:A788 31.0.101.1".into(),
    };
    let capabilities = Capabilities {
        codecs: vec![record("h264", Some(route("a", RouteKind::Memory)))],
        crashed: Vec::new(),
    };
    assert_eq!(store::load(&path, &key), None);
    store::save(&path, key.clone(), &capabilities);
    assert_eq!(store::load(&path, &key), Some(capabilities));
    let updated_driver = store::Key {
        adapters: vec!["8086:A788 32.0.101.2".into()],
        ..key.clone()
    };
    assert_eq!(store::load(&path, &updated_driver), None);
    std::fs::write(&path, "{ not json").unwrap();
    assert_eq!(store::load(&path, &key), None);
}
