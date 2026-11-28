//! The probe result on disk, valid only for the drivers, Windows version and
//! app version it was measured with.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tracing::warn;

use super::Capabilities;

/// File name, next to the engine's config file.
const FILE_NAME: &str = "encoder-capabilities.json";

/// Everything that can change what the PC encodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Key {
    pub app: String,
    pub windows: String,
    /// `vendor:device driver` of every adapter, in DXGI order.
    pub adapters: Vec<String>,
    /// The adapter the capture runs on.
    pub capture: String,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    key: Key,
    capabilities: Capabilities,
}

/// Where the result of the config at `config_path` is kept.
#[must_use]
pub fn path_beside(config_path: &Path) -> PathBuf {
    config_path.with_file_name(FILE_NAME)
}

/// The stored result, if it was measured under `key`.
#[must_use]
pub fn load(path: &Path, key: &Key) -> Option<Capabilities> {
    let text = std::fs::read_to_string(path).ok()?;
    let stored: Stored = serde_json::from_str(&text)
        .map_err(|error| warn!(%error, path = %path.display(), "unreadable probe result"))
        .ok()?;
    (stored.key == *key).then_some(stored.capabilities)
}

/// Replaces the stored result. A failure only means probing again next time.
pub fn save(path: &Path, key: Key, capabilities: &Capabilities) {
    let stored = Stored {
        key,
        capabilities: capabilities.clone(),
    };
    let written = serde_json::to_vec_pretty(&stored)
        .map_err(std::io::Error::from)
        .and_then(|bytes| {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            // Written aside and renamed, so a cut write leaves no half file.
            let temporary = path.with_extension("json.tmp");
            std::fs::write(&temporary, bytes)?;
            std::fs::rename(&temporary, path)
        });
    if let Err(error) = written {
        warn!(%error, path = %path.display(), "cannot save the probe result");
    }
}

/// The key of this PC as it is now.
///
/// # Errors
/// When the adapters cannot be queried.
#[cfg(windows)]
pub fn current_key() -> Result<Key, otomachi_common::OtomachiError> {
    use otomachi_encoder_win::{Adapter, list_adapters, video_device, windows_build};

    let describe = |a: &Adapter| {
        format!(
            "{:04X}:{:04X} {}",
            a.vendor_id,
            a.device_id,
            a.driver.as_deref().unwrap_or("unknown")
        )
    };
    let capture = Adapter::of_device(&video_device(None)?)?;
    Ok(Key {
        app: env!("CARGO_PKG_VERSION").to_string(),
        windows: windows_build(),
        adapters: list_adapters()?.iter().map(describe).collect(),
        capture: describe(&capture),
    })
}
