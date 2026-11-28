//! What the UI is told about this PC's encoders (ADR-033).

use super::*;
use crate::capabilities::{Capabilities, CapabilityState, RouteKind, StoredRoute};
use crate::service::devices::describe_encoders;

fn record(codec: &str, speed: Option<u64>) -> CodecRecord {
    CodecRecord {
        codec: codec.into(),
        best: speed.map(|_| StoredRoute {
            backend: format!("measured {codec}"),
            route: RouteKind::Texture,
        }),
        pixels_per_second: speed,
        error: speed.is_none().then(|| "no route".into()),
    }
}

#[test]
fn encoders_are_listed_as_testing_while_the_pc_is_measured() {
    let listed = describe_encoders(fake_encoders(), &CapabilityState::Probing);
    assert!(listed.iter().all(|e| e.status == EncoderStatus::Testing));
    let unknown = describe_encoders(fake_encoders(), &CapabilityState::Unknown);
    assert_eq!(unknown, fake_encoders());
}

#[cfg(windows)]
#[test]
fn measured_codecs_are_ready_slow_or_unavailable() {
    let pixels_1080p = 1920 * 1080;
    let known = CapabilityState::Known(Capabilities {
        codecs: vec![
            record("h264", Some(pixels_1080p * 300)),
            record("hevc", Some(pixels_1080p * 33)),
            record("av1", None),
        ],
        crashed: Vec::new(),
    });
    let listed = describe_encoders(fake_encoders(), &known);
    let summary: Vec<_> = listed
        .iter()
        .map(|e| (e.codec.as_str(), e.status, e.hardware, e.fps_1080p))
        .collect();
    assert_eq!(
        summary,
        [
            ("h264", EncoderStatus::Ready, true, Some(300)),
            ("hevc", EncoderStatus::Slow, true, Some(33)),
            ("av1", EncoderStatus::Unavailable, false, None),
        ]
    );
    assert_eq!(listed[0].name, "measured h264");
}
