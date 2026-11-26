# ADR-022: Settings surface (UpdateSettings)

## Context
OtomachiClips should behave like NVIDIA Instant Replay / Xbox Game Bar: a global
hotkey saves the last N seconds and everything is configurable from the app.
Until now only fps, bitrate, codec and source could change over IPC.

## Decision
- One additive message, `UpdateSettings(SettingsPatch)`. Every field is
  `Option` (`None` = unchanged): `replay_duration_seconds` (5..=600), `hotkey`,
  `replay_enabled`, `output_dir`, `system_audio_enabled`, `mic_enabled`,
  `mic_device_id`, `output_resolution`, `quality_preset`, `fps` (30 or 60),
  `bitrate_kbps` (>= 1000), `codec`. `Reconfigure` stays for old clients and
  runs the same code (fps range 1..=240 as before).
- Atomic: everything is validated first; an invalid field returns
  `ErrorResponse` naming it and nothing changes. On success the pipeline is
  restarted once if fps, bitrate, codec, resolution, system audio or mic
  changed, and the config is persisted (ADR-014).
- Encodings: `mic_device_id` `""` = default microphone (stored `None`);
  `output_dir` `""` = the library folder; `output_resolution` is `native`,
  `1080p` or `720p`.
- Presets: `rendimiento` 30/8000, `equilibrado` 60/16000, `alta` 60/30000,
  `personalizado` keeps manual values (`otomachi_common::preset_params`).
  Choosing a preset sets fps/bitrate; manual fps/bitrate that differ from the
  preset turn it into `personalizado`. Old labels (`Balanced`) load as the
  Spanish names.
- Replay duration: the buffers are recreated (cleared) without restarting the
  pipeline. The old code never resized them on an fps change either; now fps
  and duration changes both do.
- Hotkey: `HotkeyController` registers the new combo on a new thread first and
  stops the old one only afterwards, so a taken combo (`ErrorResponse`
  "Atajo en uso por otra aplicación") leaves the old one active. `EngineStatus`
  has `hotkey` and `hotkey_registered`. `--hotkey/--no-hotkey` still apply at
  startup and are not persisted. The hotkey, tray and UI quick save use the
  full configured replay duration (`EngineService::save_quick`).
- Instant Replay on/off: `replay_enabled` (default true). The engine starts
  capturing at launch iff it is true and `--no-autostart` is absent.
  `StartReplay`/`StopCapture` set and persist it.
- Output folder: the library DB (`clips.db`) stays in `--output-dir` or the
  default folder and never moves; `output_dir` only decides where new clips are
  written. At startup the config's `output_dir` no longer relocates the DB.
  `StorageManager::add_clip_dir` adds the configured folder to the allowed
  roots (DB folder + added ones): files are still only deleted inside those.
  The desktop must add the `GetConfig.output_path` folder to its own
  `StorageManager` to delete clips saved there.
- `system_audio_enabled` replaces `audio_enabled` (serde alias keeps old
  files loading) and drives `CaptureRunner::set_audio`. `mic_enabled`,
  `mic_device_id` and `output_resolution` are stored, validated and persisted;
  Block 2 implements their behavior.
- `GetAudioDevices` -> `AudioDevicesResponse(Vec<{id,name,is_default,kind}>)`
  (`render`/`capture`); empty in simulated mode. A non-empty `mic_device_id`
  must be a current capture endpoint (real pipeline).
- Saved-clip notification: `EngineStatus.clips_saved`, `last_clip`
  `{id,path,duration_seconds,source}` and `last_save_error`. `SaveReplay` has an
  optional `source` (`ui` default, `tray`, `hotkey`).

## Consequences
- All new wire fields are `serde(default)`: old clients and old engines keep
  talking.
- Restart-on-change drops the buffered seconds, as `Reconfigure` already did.
- If the hotkey changed and the pipeline restart then fails, the previous combo
  is re-registered; if there was none, the new one stays registered.
