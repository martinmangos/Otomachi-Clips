"""Drives an isolated, portable copy of OBS Studio as a benchmark recorder
(ADR-039): the same window, size, frame rate, bitrate, key-frame interval,
H.264 profile and replay length as OtomachiClips, without audio devices.

    python -I obs_driver.py start --folder F --window TITLE [options]
    python -I obs_driver.py save  --folder F
    python -I obs_driver.py stop  --folder F

`start` prints {"pid": n} once the replay buffer runs; `save` prints
{"path": clip}. The copy lives in target/tools/obs-bench (copied from the
installed OBS); the user's OBS and its settings are never touched.
"""
import argparse
import ctypes
import json
import subprocess
import sys
import time
from ctypes import wintypes
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OBS = ROOT / "target" / "tools" / "obs-bench"
CONFIG = OBS / "config" / "obs-studio"
SCRIPT = Path(__file__).with_name("obs_bench.lua")
WINDOW_CLASS = "OtomachiBenchWorkload"
EXECUTABLE = "gpu-workload.exe"


def fail(message):
    print(message, file=sys.stderr)
    sys.exit(1)


def ini(path, sections):
    path.parent.mkdir(parents=True, exist_ok=True)
    lines = []
    for section, values in sections.items():
        lines.append(f"[{section}]")
        lines += [f"{key}={value}" for key, value in values.items()]
        lines.append("")
    path.write_text("\n".join(lines), encoding="utf-8")


def source(args):
    window = f"{args.window}:{WINDOW_CLASS}:{EXECUTABLE}"
    if args.method == "game":
        return "game_capture", {"capture_mode": "window", "window": window, "priority": 1,
                                "capture_cursor": True}
    # method 2 is Windows Graphics Capture, the API OtomachiClips uses.
    return "window_capture", {"window": window, "priority": 1, "method": 2, "cursor": True}


def configure(args, folder):
    ini(CONFIG / "global.ini", {"General": {"EnableAutoUpdates": "false", "Pre31Migrated": "true"},
                                "Video": {"AdapterIdx": args.adapter}})
    ini(CONFIG / "user.ini", {
        "General": {"FirstRun": "true", "ConfirmOnExit": "false", "Pre31Migrated": "true"},
        "Basic": {"Profile": "Bench", "ProfileDir": "Bench", "SceneCollection": "Bench",
                  "SceneCollectionFile": "Bench"},
        "BasicWindow": {"SysTrayEnabled": "true", "SysTrayWhenStarted": "true",
                        "PreviewEnabled": "false"},
        "Video": {"AdapterIdx": args.adapter}})
    encoder = {"qsv": "obs_qsv11_v2", "nvenc": "obs_nvenc_h264_tex"}[args.encoder]
    clips = (folder / "clips").as_posix()
    profile = CONFIG / "basic" / "profiles" / "Bench"
    ini(profile / "basic.ini", {
        "General": {"Name": "Bench"},
        "Output": {"Mode": "Advanced"},
        "AdvOut": {"RecType": "Standard", "RecEncoder": encoder, "Encoder": encoder, "RecTracks": 1,
                   "RecFilePath": clips, "RecFormat2": "mp4", "RecRB": "true",
                   "RecRBTime": args.seconds, "RecRBSize": 1024, "RecUseRescale": "false"},
        "Video": {"BaseCX": args.width, "BaseCY": args.height, "OutputCX": args.width,
                  "OutputCY": args.height, "FPSType": 0, "FPSCommon": args.fps,
                  "ColorFormat": "NV12", "ColorSpace": "709", "ColorRange": "Partial"},
        "Audio": {"SampleRate": 48000},
    })
    settings = {"rate_control": "CBR", "bitrate": args.kbps, "keyint_sec": 1, "profile": "main",
                "bframes": 0, "bf": 0}
    if args.encoder == "qsv":
        # OBS's default latency ("normal") is left alone: forcing "ultra-low"
        # made it leave most frames unencoded with the GPU saturated.
        settings["target_usage"] = args.preset or "TU4"
    elif args.preset:
        settings["preset"] = args.preset
    # Any other encoder setting; OBS's log lists the ones it ends up using.
    for pair in args.set:
        key, _, value = pair.partition("=")
        settings[key] = {"true": True, "false": False}.get(value, value)
    (profile / "recordEncoder.json").write_text(json.dumps(settings), encoding="utf-8")
    kind, capture = source(args)
    scene = {
        "name": "Bench", "current_scene": "Scene", "current_program_scene": "Scene",
        "scene_order": [{"name": "Scene"}],
        "sources": [
            {"name": "Capture", "id": kind, "versioned_id": kind, "settings": capture},
            {"name": "Scene", "id": "scene", "versioned_id": "scene", "settings": {
                "id_counter": 1, "items": [{"name": "Capture", "id": 1, "visible": True, "align": 5,
                                            "pos": {"x": 0.0, "y": 0.0},
                                            "scale": {"x": 1.0, "y": 1.0}, "bounds_type": 0}]}},
        ],
        "modules": {"scripts-tool": [{"path": SCRIPT.as_posix(),
                                      "settings": {"folder": folder.as_posix()}}]},
    }
    if args.desktop_audio:
        scene["DesktopAudioDevice1"] = {"name": "Desktop Audio", "id": "wasapi_output_capture",
                                        "versioned_id": "wasapi_output_capture",
                                        "settings": {"device_id": "default"}, "mixers": 255}
    scenes = CONFIG / "basic" / "scenes"
    scenes.mkdir(parents=True, exist_ok=True)
    (scenes / "Bench.json").write_text(json.dumps(scene), encoding="utf-8")


def wait_for(path, seconds, what):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if path.exists():
            text = path.read_text(encoding="utf-8")
            path.unlink()
            return text
        time.sleep(0.02)
    fail(f"OBS did not {what} in {seconds} s")


def exited(pid, seconds):
    """Waits for process `pid` to end; True once it has."""
    synchronize = 0x00100000
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    handle = kernel32.OpenProcess(synchronize, False, pid)
    if not handle:
        return True
    try:
        return kernel32.WaitForSingleObject(handle, int(seconds * 1000)) == 0
    finally:
        kernel32.CloseHandle(handle)


def start(args, folder):
    if not (OBS / "bin" / "64bit" / "obs64.exe").is_file():
        fail(f"no portable OBS copy at {OBS}: copy the installed one there (benchmarks/README.md)")
    (folder / "clips").mkdir(parents=True, exist_ok=True)
    for name in ("started", "saved", "save", "stop"):
        (folder / name).unlink(missing_ok=True)
    configure(args, folder)
    flags = subprocess.DETACHED_PROCESS | subprocess.CREATE_NEW_PROCESS_GROUP
    process = subprocess.Popen(
        [str(OBS / "bin" / "64bit" / "obs64.exe"), "--portable", "--multi", "--disable-updater",
         "--disable-missing-files-check", "--minimize-to-tray", "--profile", "Bench",
         "--collection", "Bench", "--startreplaybuffer"],
        cwd=OBS / "bin" / "64bit", stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL, creationflags=flags, close_fds=True)
    (folder / "obs.pid").write_text(str(process.pid), encoding="utf-8")
    wait_for(folder / "started", 45, "start its replay buffer")
    print(json.dumps({"pid": process.pid}))


def save(folder):
    (folder / "saved").unlink(missing_ok=True)
    (folder / "save").write_text("", encoding="utf-8")
    print(json.dumps({"path": wait_for(folder / "saved", 30, "save the replay")}))


def stop(folder):
    pid = int((folder / "obs.pid").read_text(encoding="utf-8"))
    (folder / "stop").write_text("", encoding="utf-8")
    time.sleep(1.5)
    # Without /F this closes the window, as a user would.
    subprocess.run(["taskkill", "/PID", str(pid)], capture_output=True)
    if exited(pid, 30):
        return
    subprocess.run(["taskkill", "/PID", str(pid), "/F"], capture_output=True)
    exited(pid, 10)
    print("OBS had to be forced to close", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("command", choices=["start", "save", "stop"])
    parser.add_argument("--folder", required=True, type=Path)
    parser.add_argument("--window")
    parser.add_argument("--method", choices=["window", "game"], default="window")
    parser.add_argument("--encoder", choices=["qsv", "nvenc"], default="qsv")
    parser.add_argument("--preset", help="QSV target usage (TU1-TU7) or NVENC preset")
    parser.add_argument("--desktop-audio", action="store_true",
                        help="record the PC's own sound, as OBS's Desktop Audio does")
    parser.add_argument("--set", action="append", default=[], metavar="KEY=VALUE",
                        help="encoder setting; may be repeated")
    parser.add_argument("--adapter", type=int, default=0, help="OBS video adapter index")
    parser.add_argument("--fps", type=int, default=60)
    parser.add_argument("--seconds", type=int, default=15)
    parser.add_argument("--kbps", type=int, default=16000)
    parser.add_argument("--width", type=int, default=1920)
    parser.add_argument("--height", type=int, default=1080)
    args = parser.parse_args()
    folder = args.folder.resolve()
    if args.command == "start":
        if not args.window:
            fail("start needs --window")
        start(args, folder)
    elif args.command == "save":
        save(folder)
    else:
        stop(folder)


if __name__ == "__main__":
    main()
