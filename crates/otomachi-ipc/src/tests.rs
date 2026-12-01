use super::*;

#[test]
fn message_roundtrip_json() {
    let msg = IpcMessage::request(42, MessageType::GetEngineStatus);
    let json = msg.to_json();
    let restored: IpcMessage = serde_json::from_str(&json).unwrap();
    assert_eq!(msg.sequence_id, restored.sequence_id);
    assert_eq!(msg.message_type, restored.message_type);
}

#[test]
fn frame_encode_decode() {
    let msg = start_replay_request(100);
    let frame = Frame::encode(&msg);
    let decoded = Frame::decode(&frame.to_bytes()).unwrap();
    assert_eq!(decoded.sequence_id, 100);
    match decoded.message_type {
        MessageType::StartReplay => {}
        _ => panic!("expected StartReplay"),
    }
}

#[test]
fn frame_too_short_fails() {
    let result = Frame::decode(&[0x00, 0x01]);
    assert!(result.is_err());
}

#[test]
fn frame_truncated_fails() {
    // Write length=100 but only provide 4 bytes header
    let frame_bytes: Vec<u8> = vec![0x00, 0x00, 0x64, 0x00]; // length = 100
    let result = Frame::decode(&frame_bytes);
    assert!(result.is_err());
}

#[test]
fn save_replay_request_serializes() {
    let msg = save_replay_request(5, "test_clip".to_string(), 30);
    let json = msg.to_json();
    let restored: IpcMessage = serde_json::from_str(&json).unwrap();
    assert_eq!(restored.sequence_id, 5);
    match &restored.message_type {
        MessageType::SaveReplay {
            name,
            duration_seconds,
            source,
        } => {
            assert_eq!(name, "test_clip");
            assert_eq!(*duration_seconds, 30);
            assert_eq!(source, "ui");
        }
        _ => panic!("expected SaveReplay"),
    }
}

#[test]
fn engine_status_roundtrip() {
    let status = EngineStatus {
        state: "Capturing".to_string(),
        fps: 60,
        bitrate_kbps: 8000,
        replay_duration_seconds: 60,
        buffer_usage_percent: 45.2,
        is_recording: true,
        encoder: Some("NVIDIA H.264 Encoder MFT".to_string()),
        encoder_hardware: Some(true),
        last_error: Some("boom".to_string()),
        codec: Some("hevc".to_string()),
        hotkey: "Ctrl+Shift+F9".to_string(),
        hotkey_registered: true,
        clips_saved: 3,
        last_clip: Some(LastClip {
            id: "ab".to_string(),
            path: r"C:\clips.mp4".to_string(),
            duration_seconds: 59.9,
            source: "hotkey".to_string(),
        }),
        last_save_error: Some("replay buffer is empty".to_string()),
        warning: Some("microphone unavailable".to_string()),
        capture_gpu: Some(CaptureGpu {
            name: "GPU".to_string(),
            high_performance: true,
            high_performance_failed: false,
        }),
    };
    let json = serde_json::to_string(&status).unwrap();
    let restored: EngineStatus = serde_json::from_str(&json).unwrap();
    assert_eq!(status, restored);
}

#[test]
fn engine_status_without_encoder_fields_still_parses() {
    let old = r#"{"state":"Ready","fps":60,"bitrate_kbps":8000,"replay_duration_seconds":60,"buffer_usage_percent":0.0,"is_recording":false}"#;
    let status: EngineStatus = serde_json::from_str(old).unwrap();
    assert_eq!(status.encoder, None);
    assert_eq!(status.encoder_hardware, None);
    assert_eq!(status.last_error, None);
    assert_eq!(status.codec, None);
    assert_eq!(status.hotkey, "");
    assert!(!status.hotkey_registered);
    assert_eq!(status.clips_saved, 0);
    assert_eq!(status.last_clip, None);
    assert_eq!(status.last_save_error, None);
    assert_eq!(status.warning, None);
}

#[test]
fn save_replay_without_source_defaults_to_ui() {
    let old = r#"{"SaveReplay":{"name":"x","duration_seconds":30}}"#;
    assert_eq!(
        serde_json::from_str::<MessageType>(old).unwrap(),
        MessageType::SaveReplay {
            name: "x".to_string(),
            duration_seconds: 30,
            source: "ui".to_string()
        }
    );
    let msg = save_replay_request_from(1, "hotkey".to_string(), 60, "hotkey");
    assert!(msg.to_json().contains(r#""source":"hotkey""#));
}

#[test]
fn engine_config_from_old_engine_gets_defaults() {
    let old = r#"{"target_fps":60,"target_bitrate_kbps":16000,"replay_duration_seconds":60,"output_path":"C:/clips","capture_source_id":"monitor:0"}"#;
    let config: EngineConfig = serde_json::from_str(old).unwrap();
    assert_eq!(config.video_codec, "");
    assert!(config.replay_enabled);
    assert!(config.system_audio_enabled);
    assert!(!config.mic_enabled);
    assert_eq!(config.mic_device_id, None);
    assert_eq!(config.output_resolution, "native");
}

#[test]
fn update_settings_json_shape_and_empty_patch() {
    let patch = SettingsPatch {
        replay_duration_seconds: Some(120),
        hotkey: Some("Ctrl+Alt+S".to_string()),
        mic_device_id: Some(String::new()),
        ..SettingsPatch::default()
    };
    let json = serde_json::to_string(&MessageType::UpdateSettings(patch.clone())).unwrap();
    assert_eq!(
        json,
        r#"{"UpdateSettings":{"replay_duration_seconds":120,"hotkey":"Ctrl+Alt+S","mic_device_id":""}}"#
    );
    assert_eq!(
        serde_json::from_str::<MessageType>(&json).unwrap(),
        MessageType::UpdateSettings(patch)
    );
    assert_eq!(
        serde_json::from_str::<MessageType>(r#"{"UpdateSettings":{}}"#).unwrap(),
        MessageType::UpdateSettings(SettingsPatch::default())
    );
}

#[test]
fn audio_devices_messages_roundtrip() {
    assert_eq!(
        serde_json::to_string(&MessageType::GetAudioDevices).unwrap(),
        "\"GetAudioDevices\""
    );
    let list = vec![AudioDeviceEntry {
        id: "{0.0.1.00000000}.x".to_string(),
        name: "Mic".to_string(),
        is_default: true,
        kind: "capture".to_string(),
    }];
    let resp = IpcMessage::response(
        1,
        MessageType::AudioDevicesResponse(list.clone()),
        String::new(),
    );
    assert_eq!(
        IpcMessage::from_json(&resp.to_json()).unwrap().message_type,
        MessageType::AudioDevicesResponse(list)
    );
}

#[test]
fn capture_source_info_roundtrip() {
    let src = CaptureSourceInfo {
        id: "win-001".to_string(),
        name: "Valorant".to_string(),
        kind: SourceKind::Window,
        resolution: Some((1920, 1080)),
        primary: false,
        model: None,
        internal: false,
        app_path: Some(r"C:\Games\game.exe".to_string()),
        minimized: true,
    };
    let json = serde_json::to_string(&src).unwrap();
    let restored: CaptureSourceInfo = serde_json::from_str(&json).unwrap();
    assert_eq!(src.id, restored.id);
    assert_eq!(src, restored);
}

#[test]
fn source_kind_serialization() {
    for kind in [
        SourceKind::Window,
        SourceKind::Monitor,
        SourceKind::Application,
    ] {
        let json = serde_json::to_string(&kind).unwrap();
        let restored: SourceKind = serde_json::from_str(&json).unwrap();
        assert_eq!(kind, restored);
    }
}

#[test]
fn message_type_discriminant() {
    // Verify each MessageType variant can be serialized and deserialized
    let variants = [
        MessageType::GetEngineStatus,
        MessageType::StartReplay,
        MessageType::StopCapture,
        MessageType::GetSources,
    ];
    for v in &variants {
        let json = serde_json::to_string(v).unwrap();
        let restored: MessageType = serde_json::from_str(&json).unwrap();
        assert_eq!(*v, restored);
    }
}

#[test]
fn set_source_roundtrip_over_frame() {
    let msg = set_source_request(7, "window:131350".to_string());
    let decoded = Frame::decode(&Frame::encode(&msg).to_bytes()).unwrap();
    assert_eq!(decoded.sequence_id, 7);
    assert_eq!(
        decoded.message_type,
        MessageType::SetSource {
            source_id: "window:131350".to_string()
        }
    );
    assert!(decoded.payload.is_none());
}

#[test]
fn get_active_source_roundtrip() {
    let msg = get_active_source_request(8);
    let decoded = Frame::decode(&Frame::encode(&msg).to_bytes()).unwrap();
    assert_eq!(decoded.sequence_id, 8);
    assert_eq!(decoded.message_type, MessageType::GetActiveSource);
}

#[test]
fn active_source_response_roundtrip() {
    let msg = IpcMessage::response(
        9,
        MessageType::ActiveSourceResponse {
            source_id: "monitor:1".to_string(),
            width: 2560,
            height: 1440,
        },
        String::new(),
    );
    let restored = IpcMessage::from_json(&msg.to_json()).unwrap();
    assert_eq!(restored.message_type, msg.message_type);
    assert_eq!(
        restored.message_type,
        MessageType::ActiveSourceResponse {
            source_id: "monitor:1".to_string(),
            width: 2560,
            height: 1440,
        }
    );
}

#[test]
fn shutdown_engine_roundtrip() {
    let msg = shutdown_engine_request(10);
    let decoded = Frame::decode(&Frame::encode(&msg).to_bytes()).unwrap();
    assert_eq!(decoded.sequence_id, 10);
    assert_eq!(decoded.message_type, MessageType::ShutdownEngine);
    assert_eq!(
        serde_json::to_string(&MessageType::ShutdownEngine).unwrap(),
        "\"ShutdownEngine\""
    );
}

#[test]
fn existing_wire_format_is_unchanged() {
    // Clients built before the source-selection messages must keep working.
    let json = r#"{"sequence_id":3,"message_type":"GetSources"}"#;
    let msg = IpcMessage::from_json(json).unwrap();
    assert_eq!(msg.message_type, MessageType::GetSources);
    assert_eq!(
        serde_json::to_string(&MessageType::StopCapture).unwrap(),
        "\"StopCapture\""
    );
    let err = MessageType::ErrorResponse {
        message: "x".to_string(),
    };
    assert_eq!(
        serde_json::to_string(&err).unwrap(),
        r#"{"ErrorResponse":{"message":"x"}}"#
    );
}

#[test]
fn reconfigure_without_codec_still_parses() {
    let old = r#"{"Reconfigure":{"fps":60,"bitrate_kbps":16000}}"#;
    assert_eq!(
        serde_json::from_str::<MessageType>(old).unwrap(),
        MessageType::Reconfigure {
            fps: 60,
            bitrate_kbps: 16_000,
            codec: None
        }
    );
}

#[test]
fn reconfigure_with_codec_roundtrips() {
    let msg = reconfigure_request(11, 60, 16_000, Some("hevc".to_string()));
    let decoded = Frame::decode(&Frame::encode(&msg).to_bytes()).unwrap();
    assert_eq!(decoded.message_type, msg.message_type);
    assert!(msg.to_json().contains(r#""codec":"hevc""#));
}

#[test]
fn encoders_messages_roundtrip() {
    let req = get_encoders_request(12);
    let decoded = Frame::decode(&Frame::encode(&req).to_bytes()).unwrap();
    assert_eq!(decoded.message_type, MessageType::GetEncoders);

    let entries = vec![EncoderEntry {
        codec: "hevc".to_string(),
        name: "NVIDIA HEVC Encoder MFT".to_string(),
        hardware: true,
        status: EncoderStatus::Ready,
        fps_1080p: Some(310),
    }];
    assert!(
        serde_json::to_string(&entries)
            .unwrap()
            .contains(r#""status":"ready","fps_1080p":310"#)
    );
    let resp = IpcMessage::response(
        12,
        MessageType::EncodersResponse(entries.clone()),
        String::new(),
    );
    let restored = IpcMessage::from_json(&resp.to_json()).unwrap();
    assert_eq!(
        restored.message_type,
        MessageType::EncodersResponse(entries)
    );
}

#[test]
fn unknown_message_type_is_rejected() {
    let json = r#"{"sequence_id":1,"message_type":"SetSourceTypo"}"#;
    assert!(IpcMessage::from_json(json).is_err());
}

#[test]
fn sequence_id_monotonic() {
    for seq in 0..1000u64 {
        let msg = IpcMessage::request(seq, MessageType::GetEngineStatus);
        assert_eq!(msg.sequence_id, seq);
    }
}
