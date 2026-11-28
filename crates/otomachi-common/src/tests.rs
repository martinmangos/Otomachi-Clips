//! Unit tests for otomachi-common types and contracts.
//!
//! Run with: `cargo test -p otomachi-common`

use crate::{
    CaptureSource, Codec, EncoderCapabilities, EncodingResolution, EngineConfig, EngineState,
    TransitionError, Vendor,
};

// ─── EngineState transitions ────────────────────────────────────────────────

#[test]
fn state_stopped_can_only_transition_to_initializing() {
    let s = EngineState::Stopped;
    assert!(s.try_transition(EngineState::Initializing).is_ok());
    assert!(s.try_transition(EngineState::Ready).is_err());
    assert!(s.try_transition(EngineState::Capturing).is_err());
}

#[test]
fn state_initializing_can_go_to_ready_or_failed() {
    let s = EngineState::Initializing;
    assert!(s.try_transition(EngineState::Ready).is_ok());
    assert!(s.try_transition(EngineState::Failed).is_ok());
    assert!(s.try_transition(EngineState::Capturing).is_err());
}

#[test]
fn state_ready_can_go_to_capturing_reconfiguring_or_failed() {
    let s = EngineState::Ready;
    assert!(s.try_transition(EngineState::Capturing).is_ok());
    assert!(s.try_transition(EngineState::Reconfiguring).is_ok());
    assert!(s.try_transition(EngineState::Failed).is_ok());
    assert!(s.try_transition(EngineState::Stopped).is_err());
}

#[test]
fn state_capturing_can_go_to_ready_reconfiguring_saving_or_failed() {
    let s = EngineState::Capturing;
    assert!(s.try_transition(EngineState::Ready).is_ok()); // stop replay
    assert!(s.try_transition(EngineState::Reconfiguring).is_ok());
    assert!(s.try_transition(EngineState::Saving).is_ok());
    assert!(s.try_transition(EngineState::Failed).is_ok());
    assert!(s.try_transition(EngineState::Stopped).is_err());
}

#[test]
fn state_reconfiguring_can_go_to_capturing_ready_or_failed() {
    let s = EngineState::Reconfiguring;
    assert!(s.try_transition(EngineState::Capturing).is_ok());
    assert!(s.try_transition(EngineState::Ready).is_ok());
    assert!(s.try_transition(EngineState::Failed).is_ok());
}

#[test]
fn state_saving_can_only_go_to_capturing() {
    let s = EngineState::Saving;
    assert!(s.try_transition(EngineState::Capturing).is_ok());
    assert!(s.try_transition(EngineState::Ready).is_err());
    assert!(s.try_transition(EngineState::Failed).is_err()); // saving doesn't directly go to failed
}

#[test]
fn state_recovering_can_go_to_ready_or_failed() {
    let s = EngineState::Recovering;
    assert!(s.try_transition(EngineState::Ready).is_ok());
    assert!(s.try_transition(EngineState::Failed).is_ok());
}

#[test]
fn state_failed_only_leaves_to_ready() {
    let s = EngineState::Failed;
    assert_eq!(s.next_states(), &[EngineState::Ready]);
    for target in [
        EngineState::Stopped,
        EngineState::Initializing,
        EngineState::Capturing,
        EngineState::Reconfiguring,
        EngineState::Saving,
        EngineState::Recovering,
    ] {
        assert!(s.try_transition(target).is_err());
    }
}

#[test]
fn state_active_states_can_enter_recovering() {
    for s in [
        EngineState::Ready,
        EngineState::Capturing,
        EngineState::Reconfiguring,
    ] {
        assert!(s.try_transition(EngineState::Recovering).is_ok());
    }
}

#[test]
fn is_capturing_returns_true_for_capturing_and_saving() {
    assert!(EngineState::Capturing.is_capturing());
    assert!(EngineState::Saving.is_capturing());
}

#[test]
fn is_capturing_returns_false_for_non_active_states() {
    assert!(!EngineState::Stopped.is_capturing());
    assert!(!EngineState::Initializing.is_capturing());
    assert!(!EngineState::Ready.is_capturing());
    assert!(!EngineState::Reconfiguring.is_capturing());
    assert!(!EngineState::Recovering.is_capturing());
    assert!(!EngineState::Failed.is_capturing());
}

#[test]
fn is_terminal_only_for_failed() {
    assert!(EngineState::Failed.is_terminal());
    assert!(!EngineState::Stopped.is_terminal());
    assert!(!EngineState::Ready.is_terminal());
    assert!(!EngineState::Recovering.is_terminal());
}

#[test]
fn transition_error_message_contains_from_and_to() {
    let err = TransitionError {
        from: EngineState::Ready,
        to: EngineState::Stopped,
    };
    let msg = format!("{}", err);
    assert!(
        msg.contains("Ready"),
        "error message should contain 'Ready': {}",
        msg
    );
    assert!(
        msg.contains("Stopped"),
        "error message should contain 'Stopped': {}",
        msg
    );
}

// ─── CaptureSource labels ───────────────────────────────────────────────────

#[test]
fn capture_source_window_label_returns_name() {
    let src = CaptureSource::Window {
        name: "Counter-Strike 2".to_string(),
    };
    assert_eq!(src.label(), "Counter-Strike 2");
}

#[test]
fn capture_source_monitor_label_returns_name() {
    let src = CaptureSource::Monitor {
        id: 0,
        name: "Primary Display".to_string(),
    };
    assert_eq!(src.label(), "Primary Display");
}

#[test]
fn capture_source_application_label_returns_pid_string() {
    let src = CaptureSource::Application { pid: 12345 };
    assert_eq!(src.label(), "PID 12345");
}

// ─── EngineConfig validation ────────────────────────────────────────────────

#[test]
fn default_config_is_valid() {
    let cfg = EngineConfig::default();
    assert!(cfg.validate().is_ok());
}

#[test]
fn replay_duration_too_low_fails() {
    let mut cfg = EngineConfig::default();
    cfg.replay_duration_seconds = 4;
    assert!(cfg.validate().is_err());
}

#[test]
fn replay_duration_too_high_fails() {
    let mut cfg = EngineConfig::default();
    cfg.replay_duration_seconds = 601;
    assert!(cfg.validate().is_err());
}

#[test]
fn replay_duration_boundary_5_passes() {
    let mut cfg = EngineConfig::default();
    cfg.replay_duration_seconds = 5;
    assert!(cfg.validate().is_ok());
}

#[test]
fn replay_duration_boundary_600_passes() {
    let mut cfg = EngineConfig::default();
    cfg.replay_duration_seconds = 600;
    assert!(cfg.validate().is_ok());
}

#[test]
fn fps_zero_fails() {
    let mut cfg = EngineConfig::default();
    cfg.target_fps = 0;
    assert!(cfg.validate().is_err());
}

#[test]
fn fps_241_fails() {
    let mut cfg = EngineConfig::default();
    cfg.target_fps = 241;
    assert!(cfg.validate().is_err());
}

#[test]
fn fps_1_passes() {
    let mut cfg = EngineConfig::default();
    cfg.target_fps = 1;
    assert!(cfg.validate().is_ok());
}

#[test]
fn fps_240_passes() {
    let mut cfg = EngineConfig::default();
    cfg.target_fps = 240;
    assert!(cfg.validate().is_ok());
}

#[test]
fn bitrate_below_1000_fails() {
    let mut cfg = EngineConfig::default();
    cfg.target_bitrate_kbps = 999;
    assert!(cfg.validate().is_err());
}

#[test]
fn bitrate_1000_passes() {
    let mut cfg = EngineConfig::default();
    cfg.target_bitrate_kbps = 1000;
    assert!(cfg.validate().is_ok());
}

#[test]
fn bitrate_above_100_mbps_fails() {
    let mut cfg = EngineConfig::default();
    cfg.target_bitrate_kbps = 100_001;
    assert!(cfg.validate().is_err());
    cfg.target_bitrate_kbps = crate::MAX_BITRATE_KBPS;
    assert!(cfg.validate().is_ok());
}

// ─── EncoderCapabilities compatibility ──────────────────────────────────────

fn test_capabilities() -> EncoderCapabilities {
    EncoderCapabilities {
        vendor: Vendor::Nvenc,
        adapter_id: "GPU-0".to_string(),
        driver_version: "572.00".to_string(),
        backend: "Media Foundation".to_string(),
        codecs: vec![Codec::H264],
        profile: "main".to_string(),
        level: "5.1".to_string(),
        resolutions: vec![EncodingResolution::P1080p, EncodingResolution::P1440p],
        fps_values: vec![30, 60],
        pixel_formats: vec!["NV12".to_string()],
        bit_depth: 8,
        rate_control_modes: vec![],
        supports_reconfig: true,
        is_hardware: true,
    }
}

#[test]
fn is_compatible_with_supported_resolution_and_fps() {
    let caps = test_capabilities();
    assert!(caps.is_compatible(EncodingResolution::P1080p, 60));
    assert!(caps.is_compatible(EncodingResolution::P1440p, 30));
}

#[test]
fn is_compatible_false_for_unsupported_resolution() {
    let caps = test_capabilities();
    assert!(!caps.is_compatible(EncodingResolution::P4K, 60));
}

#[test]
fn is_compatible_fps_check_works() {
    let caps = test_capabilities();
    // 144 > max fps_value (60), so it fails even if the resolution matches.
    assert!(!caps.is_compatible(EncodingResolution::P1080p, 144));
}

#[test]
fn engine_state_as_str_is_stable() {
    assert_eq!(EngineState::Stopped.as_str(), "Stopped");
    assert_eq!(EngineState::Capturing.as_str(), "Capturing");
    assert_eq!(EngineState::Failed.as_str(), "Failed");
}

// ─── Serde round-trip ──────────────────────────────────────────────────────

#[test]
fn engine_state_serde_roundtrip() {
    let states = [
        EngineState::Stopped,
        EngineState::Initializing,
        EngineState::Ready,
        EngineState::Capturing,
        EngineState::Reconfiguring,
        EngineState::Saving,
        EngineState::Recovering,
        EngineState::Failed,
    ];
    for state in states {
        let json = serde_json::to_string(&state).unwrap();
        let restored: EngineState = serde_json::from_str(&json).unwrap();
        assert_eq!(state, restored);
    }
}

#[test]
fn capture_source_serde_roundtrip() {
    let src1 = CaptureSource::Window {
        name: "Game".to_string(),
    };
    let json = serde_json::to_string(&src1).unwrap();
    let restored: CaptureSource = serde_json::from_str(&json).unwrap();
    assert_eq!(src1, restored);

    let src2 = CaptureSource::Monitor {
        id: 1,
        name: "DP-1".to_string(),
    };
    let json = serde_json::to_string(&src2).unwrap();
    let restored: CaptureSource = serde_json::from_str(&json).unwrap();
    assert_eq!(src2, restored);

    let src3 = CaptureSource::Application { pid: 9999 };
    let json = serde_json::to_string(&src3).unwrap();
    let restored: CaptureSource = serde_json::from_str(&json).unwrap();
    assert_eq!(src3, restored);
}

#[test]
fn engine_config_serde_roundtrip() {
    let cfg = EngineConfig::default();
    let json = serde_json::to_string(&cfg).unwrap();
    let restored: EngineConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(
        cfg.replay_duration_seconds,
        restored.replay_duration_seconds
    );
    assert_eq!(cfg.target_fps, restored.target_fps);
}

// ─── TransitionError Debug format ──────────────────────────────────────────

#[test]
fn transition_error_debug_contains_state_names() {
    let err = TransitionError {
        from: EngineState::Ready,
        to: EngineState::Capturing,
    };
    let debug_str = format!("{:?}", err);
    assert!(debug_str.contains("Ready"));
    assert!(debug_str.contains("Capturing"));
}

#[test]
fn codec_serializes_lowercase_and_defaults_to_h264() {
    for (codec, name) in [
        (Codec::H264, "\"h264\""),
        (Codec::Hevc, "\"hevc\""),
        (Codec::Av1, "\"av1\""),
    ] {
        assert_eq!(serde_json::to_string(&codec).unwrap(), name);
        assert_eq!(serde_json::from_str::<Codec>(name).unwrap(), codec);
    }
    assert_eq!(Codec::default(), Codec::H264);
}
