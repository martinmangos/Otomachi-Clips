//! Turns monitors and windows into what the source picker shows.

use std::collections::HashMap;

use otomachi_capture_win::{DisplayInfo, ListedWindow, MonitorModel};
use otomachi_ipc::{CaptureSourceInfo, SourceKind};

/// The app itself is not offered: recording the recorder is never wanted.
const OWN_EXECUTABLE: &str = "otomachiclips.exe";

pub(super) fn monitor_entries(
    monitors: &[DisplayInfo],
    models: &[MonitorModel],
) -> Vec<CaptureSourceInfo> {
    monitors
        .iter()
        .map(|m| {
            let screen = models.iter().find(|s| s.device == m.name);
            CaptureSourceInfo {
                id: format!("monitor:{}", m.id),
                name: format!("Pantalla {}", m.id + 1),
                kind: SourceKind::Monitor,
                resolution: Some((m.width, m.height)),
                primary: m.primary,
                model: screen
                    .map(|s| s.model.trim().to_string())
                    .filter(|model| !model.is_empty()),
                internal: screen.is_some_and(|s| s.internal),
                app_path: None,
                minimized: false,
            }
        })
        .collect()
}

fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// One entry per executable, in the order the windows come: the id is the
/// `process:<exe>` spec, re-resolved on every restart. Its title is that of the
/// largest window on screen, which is the one capture would pick.
pub(super) fn window_entries(windows: &[ListedWindow]) -> Vec<CaptureSourceInfo> {
    let mut order: Vec<String> = Vec::new();
    let mut best: HashMap<String, &ListedWindow> = HashMap::new();
    for window in windows {
        let key = file_name(&window.exe_path).to_lowercase();
        if key == OWN_EXECUTABLE {
            continue;
        }
        match best.get(&key) {
            None => {
                order.push(key.clone());
                best.insert(key, window);
            }
            Some(current) if window.area > current.area => {
                best.insert(key, window);
            }
            Some(_) => {}
        }
    }
    order
        .iter()
        .filter_map(|key| best.get(key))
        .map(|w| CaptureSourceInfo {
            id: format!("process:{}", file_name(&w.exe_path)),
            name: w.title.clone(),
            kind: SourceKind::Window,
            resolution: None,
            primary: false,
            model: None,
            internal: false,
            app_path: Some(w.exe_path.clone()),
            minimized: w.minimized,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(title: &str, exe: &str, area: u64) -> ListedWindow {
        ListedWindow {
            title: title.into(),
            pid: 1,
            exe_path: format!(r"C:\Apps\{exe}"),
            minimized: area == 0,
            area,
        }
    }

    #[test]
    fn one_entry_per_program_titled_after_its_largest_window() {
        let entries = window_entries(&[
            window("Palette", "Editor.exe", 100),
            window("Chat", "chat.exe", 0),
            window("main.rs - Editor", "editor.exe", 5000),
            window("OtomachiClips", "OtomachiClips.exe", 9000),
        ]);
        let summary: Vec<_> = entries
            .iter()
            .map(|e| (e.id.as_str(), e.name.as_str(), e.minimized))
            .collect();
        assert_eq!(
            summary,
            [
                ("process:editor.exe", "main.rs - Editor", false),
                ("process:chat.exe", "Chat", true),
            ]
        );
    }

    #[test]
    fn monitors_are_numbered_and_carry_their_screen() {
        let monitor = |id, device: &str, primary| DisplayInfo {
            id,
            name: device.into(),
            width: 1920,
            height: 1200,
            primary,
        };
        let screen = |device: &str, model: &str, internal| MonitorModel {
            device: device.into(),
            model: model.into(),
            internal,
        };
        let entries = monitor_entries(
            &[
                monitor(0, r"\\.\DISPLAY1", true),
                monitor(1, r"\\.\DISPLAY2", false),
            ],
            &[
                screen(r"\\.\DISPLAY2", "DELL U2720Q", false),
                screen(r"\\.\DISPLAY1", "  ", true),
            ],
        );
        assert_eq!(entries[0].name, "Pantalla 1");
        assert!(entries[0].primary && entries[0].internal && entries[0].model.is_none());
        assert_eq!(entries[1].model.as_deref(), Some("DELL U2720Q"));
        assert_eq!(entries[1].id, "monitor:1");
    }
}
