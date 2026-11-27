//! Preferencias solo de escritorio (aviso y sonido al guardar), en un fichero
//! de texto `ui-prefs.txt` junto a la config del motor. El dashboard las edita
//! y la bandeja las lee en Rust, sin pasar por el motor.

use std::path::{Path, PathBuf};

use serde::Serialize;

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct UiPrefs {
    pub overlay: bool,
    pub sound: bool,
    /// 0-100, volume of the save voices.
    pub sound_volume: u8,
    /// Media Host base URL (empty = uploads not configured).
    pub upload_host: String,
    /// Secret: lives only in this local file and never goes to the UI or the logs.
    #[serde(skip)]
    pub upload_api_key: String,
    pub upload_auto: bool,
}

// Manual Debug so the key can never reach a log.
impl std::fmt::Debug for UiPrefs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiPrefs")
            .field("overlay", &self.overlay)
            .field("sound", &self.sound)
            .field("upload_host", &self.upload_host)
            .field("upload_auto", &self.upload_auto)
            .finish_non_exhaustive()
    }
}

impl UiPrefs {
    pub fn upload_configured(&self) -> bool {
        !self.upload_host.is_empty() && !self.upload_api_key.is_empty()
    }
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            overlay: true,
            sound: true,
            sound_volume: 45,
            upload_host: String::new(),
            upload_api_key: String::new(),
            upload_auto: false,
        }
    }
}

pub fn path_for(config_path: &Path) -> PathBuf {
    config_path.with_file_name("ui-prefs.txt")
}

fn parse(text: &str) -> UiPrefs {
    let mut prefs = UiPrefs::default();
    for line in text.lines() {
        match line.trim().split_once('=') {
            Some(("overlay", value)) => prefs.overlay = value.trim() != "false",
            Some(("sound", value)) => prefs.sound = value.trim() != "false",
            Some(("sound_volume", value)) => {
                prefs.sound_volume = value
                    .trim()
                    .parse::<u8>()
                    .map_or(prefs.sound_volume, |v| v.min(100));
            }
            Some(("upload_host", value)) => prefs.upload_host = value.trim().to_string(),
            Some(("upload_api_key", value)) => prefs.upload_api_key = value.trim().to_string(),
            Some(("upload_auto", value)) => prefs.upload_auto = value.trim() == "true",
            _ => {}
        }
    }
    prefs
}

/// Missing or unreadable file: defaults (both on).
pub fn load(path: &Path) -> UiPrefs {
    std::fs::read_to_string(path).map_or_else(|_| UiPrefs::default(), |text| parse(&text))
}

pub fn save(path: &Path, prefs: &UiPrefs) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    }
    let text = format!(
        "overlay={}\nsound={}\nsound_volume={}\nupload_host={}\nupload_api_key={}\nupload_auto={}\n",
        prefs.overlay,
        prefs.sound,
        prefs.sound_volume,
        // One line per value: a pasted newline must not inject other keys.
        prefs.upload_host.replace(['\r', '\n'], ""),
        prefs.upload_api_key.replace(['\r', '\n'], ""),
        prefs.upload_auto
    );
    std::fs::write(path, text).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_defaults_to_on_and_reads_flags() {
        assert_eq!(parse(""), UiPrefs::default());
        let off = parse("overlay=false\nsound=true\n");
        assert!(!off.overlay && off.sound);
    }

    #[test]
    fn old_file_without_volume_uses_default_and_bad_values_are_ignored() {
        assert_eq!(
            parse(
                "overlay=true
sound=false
"
            )
            .sound_volume,
            45
        );
        assert_eq!(
            parse(
                "sound_volume=abc
"
            )
            .sound_volume,
            45
        );
        assert_eq!(
            parse(
                "sound_volume=250
"
            )
            .sound_volume,
            100
        );
        assert_eq!(
            parse(
                "sound_volume=0
"
            )
            .sound_volume,
            0
        );
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = std::env::temp_dir().join(format!("otomachi-prefs-{}", std::process::id()));
        let path = dir.join("ui-prefs.txt");
        let prefs = UiPrefs {
            overlay: false,
            sound: false,
            sound_volume: 80,
            upload_host: "https://host.example".into(),
            upload_api_key: "mh_abc".into(),
            upload_auto: true,
        };
        save(&path, &prefs).unwrap();
        assert_eq!(load(&path), prefs);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn old_file_has_upload_off_and_key_is_not_serialized_or_debugged() {
        let old = parse(
            "overlay=true
sound=true
sound_volume=30
",
        );
        assert!(!old.upload_auto && !old.upload_configured());
        let prefs = parse(
            "upload_host=https://h.example
upload_api_key=mh_secret
",
        );
        assert!(prefs.upload_configured());
        assert!(!serde_json::to_string(&prefs).unwrap().contains("mh_secret"));
        assert!(!format!("{prefs:?}").contains("mh_secret"));
    }
}
