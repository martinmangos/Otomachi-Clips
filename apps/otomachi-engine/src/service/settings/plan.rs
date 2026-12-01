//! Validating a [`SettingsPatch`] against the current config. No side effects.

use super::*;

/// With real devices the id must be a current microphone (the list is empty
/// when unknown).
fn check_microphone(service: &EngineService, id: &str) -> Result<(), OtomachiError> {
    if !service.real_pipeline {
        return Ok(());
    }
    let devices = (service.list_audio_devices)();
    let mut microphones = devices.iter().filter(|d| d.kind == "capture").peekable();
    if microphones.peek().is_some() && !microphones.any(|d| d.id == id) {
        return Err(invalid("mic_device_id", "unknown microphone"));
    }
    Ok(())
}

pub(super) fn invalid(field: &'static str, reason: impl Into<String>) -> OtomachiError {
    OtomachiError::Config(ConfigError::InvalidField {
        field,
        reason: reason.into(),
    })
}

/// A preset sets fps and bitrate; explicit values in the same patch win.
/// Manual values that no longer match the preset make it "personalizado".
fn plan_quality(
    patch: &SettingsPatch,
    strict_fps: bool,
    next: &mut EngineConfig,
) -> Result<(), OtomachiError> {
    if let Some(name) = &patch.quality_preset {
        let preset = normalize_quality_preset(name).ok_or_else(|| {
            invalid(
                "quality_preset",
                format!(
                    "unknown preset \"{name}\" (expected rendimiento, equilibrado, alta or personalizado)"
                ),
            )
        })?;
        next.quality_preset = preset.to_string();
        if let Some((fps, bitrate)) = preset_params(preset) {
            next.target_fps = fps;
            next.target_bitrate_kbps = bitrate;
        }
    }
    if let Some(fps) = patch.fps {
        check_fps(fps, strict_fps)?;
        next.target_fps = fps;
    }
    if let Some(bitrate) = patch.bitrate_kbps {
        if bitrate < 1000 {
            return Err(invalid(
                "bitrate_kbps",
                format!("must be at least 1000 kbps, got {bitrate}"),
            ));
        }
        next.target_bitrate_kbps = bitrate;
    }
    let touched =
        patch.quality_preset.is_some() || patch.fps.is_some() || patch.bitrate_kbps.is_some();
    if touched
        && let Some((fps, bitrate)) = preset_params(&next.quality_preset)
        && (next.target_fps, next.target_bitrate_kbps) != (fps, bitrate)
    {
        next.quality_preset = "personalizado".to_string();
    }
    Ok(())
}

/// The UI offers 30, 60 and 120; `Reconfigure` accepts any rate up to 240.
fn check_fps(fps: u32, strict: bool) -> Result<(), OtomachiError> {
    let (valid, expected) = if strict {
        (matches!(fps, 30 | 60 | 120), "30, 60 or 120")
    } else {
        ((1..=240).contains(&fps), "between 1 and 240")
    };
    if valid {
        Ok(())
    } else {
        Err(invalid("fps", format!("must be {expected}, got {fps}")))
    }
}

fn plan_codec(
    service: &EngineService,
    name: &str,
    next: &mut EngineConfig,
) -> Result<(), OtomachiError> {
    let codec = Codec::parse(name).ok_or_else(|| {
        OtomachiError::Unsupported(format!(
            "codec: unknown video codec \"{name}\" (expected h264, hevc or av1)"
        ))
    })?;
    // Only H.264 has a CPU fallback; the others need a hardware MFT.
    let needs_hardware = codec != service.config.video_codec && codec != Codec::H264;
    let has_hardware = || {
        service
            .encoders()
            .iter()
            .any(|e| e.hardware && e.codec == codec.as_str())
    };
    if needs_hardware && !has_hardware() {
        return Err(OtomachiError::Unsupported(format!(
            "codec: no hardware {} encoder on this PC",
            codec.as_str()
        )));
    }
    next.video_codec = codec;
    Ok(())
}

fn plan_microphone(
    service: &EngineService,
    id: &str,
    next: &mut EngineConfig,
) -> Result<(), OtomachiError> {
    let id = id.trim();
    if id.len() > 512 || id.chars().any(char::is_control) {
        return Err(invalid("mic_device_id", "not a valid endpoint id"));
    }
    if id.is_empty() {
        next.mic_device_id = None;
        return Ok(());
    }
    check_microphone(service, id)?;
    next.mic_device_id = Some(id.to_string());
    Ok(())
}

fn plan_replay(
    service: &EngineService,
    patch: &SettingsPatch,
    next: &mut EngineConfig,
) -> Result<(), OtomachiError> {
    if let Some(seconds) = patch.replay_duration_seconds {
        if !(5..=60).contains(&seconds) {
            return Err(invalid(
                "replay_duration_seconds",
                format!("must be between 5 and 60 seconds, got {seconds}"),
            ));
        }
        next.replay_duration_seconds = seconds;
    }
    let Some(on) = patch.replay_enabled else {
        return Ok(());
    };
    let frozen = matches!(
        service.state,
        EngineState::Initializing | EngineState::Failed
    );
    if on != service.config.replay_enabled && frozen {
        return Err(invalid(
            "replay_enabled",
            format!(
                "cannot change while the engine is {}",
                service.state.as_str()
            ),
        ));
    }
    next.replay_enabled = on;
    Ok(())
}

fn plan_outputs(patch: &SettingsPatch, next: &mut EngineConfig) -> Result<(), OtomachiError> {
    if let Some(name) = &patch.output_resolution {
        next.output_resolution = OutputResolution::parse(name).ok_or_else(|| {
            invalid(
                "output_resolution",
                format!("unknown resolution \"{name}\" (expected native, 1080p or 720p)"),
            )
        })?;
    }
    if let Some(text) = &patch.output_dir {
        next.output_dir = parse_output_dir(text).map_err(|reason| invalid("output_dir", reason))?;
    }
    if let Some(on) = patch.system_audio_enabled {
        next.system_audio_enabled = on;
    }
    if let Some(on) = patch.mic_enabled {
        next.mic_enabled = on;
    }
    if let Some(name) = &patch.capture_gpu {
        next.capture_gpu = GpuPreference::parse(name).ok_or_else(|| {
            invalid(
                "capture_gpu",
                format!(
                    "unknown choice \"{name}\" (expected auto, power_saving or high_performance)"
                ),
            )
        })?;
    }
    Ok(())
}

/// The config that `patch` would produce and the hotkey to register, if any.
pub(super) fn plan_settings(
    service: &EngineService,
    patch: &SettingsPatch,
    strict_fps: bool,
) -> Result<(EngineConfig, Option<String>), OtomachiError> {
    let mut next = service.config.clone();
    plan_replay(service, patch, &mut next)?;
    plan_quality(patch, strict_fps, &mut next)?;
    if let Some(name) = &patch.codec {
        plan_codec(service, name, &mut next)?;
    }
    plan_outputs(patch, &mut next)?;
    if let Some(id) = &patch.mic_device_id {
        plan_microphone(service, id, &mut next)?;
    }
    let hotkey = match &patch.hotkey {
        Some(text) => {
            let text = text.trim();
            parse_combo(text).map_err(|e| invalid("hotkey", e.to_string()))?;
            next.hotkey_save = text.to_string();
            Some(text.to_string())
        }
        None => None,
    };
    next.validate()?;
    Ok((next, hotkey))
}
