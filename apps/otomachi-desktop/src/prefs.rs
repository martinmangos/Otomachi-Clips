//! Preferencias solo de escritorio (aviso y sonido al guardar), en un fichero
//! de texto `ui-prefs.txt` junto a la config del motor. El dashboard las edita
//! y la bandeja las lee en Rust, sin pasar por el motor.

use std::path::{Path, PathBuf};

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct UiPrefs {
    pub overlay: bool,
    pub sound: bool,
    /// 0-100, volume of the save voices.
    pub sound_volume: u8,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            overlay: true,
            sound: true,
            sound_volume: 45,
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
        "overlay={}\nsound={}\nsound_volume={}\n",
        prefs.overlay, prefs.sound, prefs.sound_volume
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
        };
        save(&path, &prefs).unwrap();
        assert_eq!(load(&path), prefs);
        let _ = std::fs::remove_dir_all(dir);
    }
}
