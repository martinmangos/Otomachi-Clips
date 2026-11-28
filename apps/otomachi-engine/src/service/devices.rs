//! What this PC offers (encoders, audio endpoints) and input parsing.

use super::*;

/// Every video encoder MFT on this PC, for all codecs. A codec whose
/// enumeration fails is skipped (logged).
#[cfg(windows)]
pub(super) fn real_encoders() -> Vec<EncoderEntry> {
    let mut out = Vec::new();
    for codec in [Codec::H264, Codec::Hevc, Codec::Av1] {
        match otomachi_encoder_win::list_video_encoders(codec) {
            Ok(list) => out.extend(list.into_iter().map(|e| EncoderEntry {
                codec: codec.as_str().to_string(),
                name: e.name,
                hardware: e.hardware,
                status: EncoderStatus::Untested,
                fps_1080p: None,
            })),
            Err(err) => warn!(codec = codec.as_str(), "encoder enumeration failed: {err}"),
        }
    }
    out
}

#[cfg(not(windows))]
pub(super) fn real_encoders() -> Vec<EncoderEntry> {
    Vec::new()
}

/// The sources of the simulated mode, shaped like real ones.
pub(super) fn placeholder_sources() -> Vec<CaptureSourceInfo> {
    let source = |id: &str, name: &str, kind: SourceKind| CaptureSourceInfo {
        id: id.to_string(),
        name: name.to_string(),
        resolution: (kind == SourceKind::Monitor).then_some((1920, 1080)),
        primary: kind == SourceKind::Monitor,
        kind,
        model: None,
        internal: false,
        app_path: None,
        minimized: false,
    };
    vec![
        source("monitor:0", "Pantalla 1", SourceKind::Monitor),
        source("window:desktop", "Juego de ejemplo", SourceKind::Window),
    ]
}

/// The entry of a measured codec. `registered` names the encoder when nothing
/// works.
fn measured_entry(record: &CodecRecord, registered: &[EncoderEntry]) -> EncoderEntry {
    let speed = record.pixels_per_second.unwrap_or_default();
    let (name, status) = match &record.best {
        Some(best) if sustains_baseline(speed) => (best.backend.clone(), EncoderStatus::Ready),
        Some(best) => (best.backend.clone(), EncoderStatus::Slow),
        None => (
            registered
                .iter()
                .find(|e| e.codec == record.codec && e.hardware)
                .map(|e| e.name.clone())
                .unwrap_or_default(),
            EncoderStatus::Unavailable,
        ),
    };
    EncoderEntry {
        codec: record.codec.clone(),
        name,
        hardware: record.best.is_some(),
        status,
        fps_1080p: record
            .best
            .as_ref()
            .map(|_| u32::try_from(speed / PIXELS_1080P).unwrap_or(u32::MAX)),
    }
}

const PIXELS_1080P: u64 = 1920 * 1080;

#[cfg(windows)]
fn sustains_baseline(pixels_per_second: u64) -> bool {
    otomachi_encoder_win::sustains(pixels_per_second, 1920, 1080, 60)
}

#[cfg(not(windows))]
fn sustains_baseline(_pixels_per_second: u64) -> bool {
    false
}

/// What the UI is told: the registered encoders until the PC has been
/// measured, then one entry per measured codec (ADR-033).
pub(super) fn describe_encoders(
    mut registered: Vec<EncoderEntry>,
    state: &CapabilityState,
) -> Vec<EncoderEntry> {
    match state {
        CapabilityState::Unknown => registered,
        CapabilityState::Probing => {
            for entry in &mut registered {
                entry.status = EncoderStatus::Testing;
            }
            registered
        }
        CapabilityState::Known(capabilities) => capabilities
            .codecs
            .iter()
            .map(|record| measured_entry(record, &registered))
            .collect(),
    }
}

/// Validates the text of `output_dir`: `""` means "library folder" (`None`);
/// otherwise an absolute folder path that exists or can be created.
pub(super) fn parse_output_dir(text: &str) -> Result<Option<PathBuf>, String> {
    use std::path::Component;

    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let path = PathBuf::from(text);
    if !path.is_absolute() {
        return Err("must be an absolute path".into());
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("must not contain '..'".into());
    }
    if path.parent().is_none() {
        return Err("must be a folder, not a drive root".into());
    }
    match path.metadata() {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err("is a file, not a folder".into()),
        Err(_) => {
            // Creatable: the closest existing ancestor must be a folder.
            if !path
                .ancestors()
                .find(|a| a.exists())
                .is_some_and(Path::is_dir)
            {
                return Err("cannot be created".into());
            }
        }
    }
    Ok(Some(path))
}

/// Audio endpoints on this PC (Windows only).
#[cfg(windows)]
pub(super) fn real_audio_devices() -> Vec<AudioDeviceEntry> {
    use otomachi_audio::DeviceKind;

    let mut out = Vec::new();
    for (kind, label) in [
        (DeviceKind::Render, "render"),
        (DeviceKind::Capture, "capture"),
    ] {
        match otomachi_audio::list_devices(kind) {
            Ok(list) => out.extend(list.into_iter().map(|d| AudioDeviceEntry {
                id: d.id,
                name: d.name,
                is_default: d.is_default,
                kind: label.to_string(),
            })),
            Err(err) => warn!(kind = label, "audio device enumeration failed: {err}"),
        }
    }
    out
}

#[cfg(not(windows))]
pub(super) fn real_audio_devices() -> Vec<AudioDeviceEntry> {
    Vec::new()
}
