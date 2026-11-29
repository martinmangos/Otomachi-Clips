"""Audio/video sync of benchmark clips (ADR-042).

    python -I avsync.py RESULTS... [--json OUT]

RESULTS is a folder of `otomachi-bench run ... --keep-clips` on a load with
`clicks = true` and `engine.audio = true`: the workload logged when each frame
reached the screen (DXGI frame statistics) and when each click was played by
the output (the device's audio clock), both on the QPC clock.

For every clip, the video fixes how clip time maps to that clock: the mean,
over its frames, of clip time minus the video reference of the frame it shows.
Each click in the clip is then compared with when it was played. Positive =
the clip's sound is late against its picture.

The video reference is when the frame reached the screen. When DXGI gives no
display statistics (or with `--video present`), it is when the workload handed
the frame to Windows; the result says which, and the two must not be mixed.
The click times come from the output's audio clock, which on one PC disagreed
with the loopback capture's timestamps by 27-47 ms (ADR-042): compare runs
with each other, and do not read one number as what the ear would hear. The
clips hold whatever the PC played: delete them afterwards.
"""
import argparse
import array
import bisect
import csv
import json
import math
import statistics
import subprocess
import sys
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).parent))
from quality import tool  # noqa: E402

RATE = 48_000
BURST = 96
TONE_HZ = 4000.0


def video_reference(path, wanted):
    """Workload frame -> seconds (QPC) on screen, or when it was presented;
    and which of the two these are."""
    rows = list(csv.DictReader(path.open(encoding="utf-8")))
    presented = {int(r["frame"]): int(r["present_after"]) / 1e7 for r in rows}
    if wanted == "present":
        return presented, "present"
    frame_of = {int(r["present_id"]): int(r["frame"]) for r in rows}
    synced = [(int(r["sync_refresh"]), int(r["sync_qpc"])) for r in rows if int(r["sync_qpc"])]
    if len(synced) < 2:
        return presented, "present"
    (first_refresh, first_qpc), (last_refresh, last_qpc) = synced[0], synced[-1]
    period = (last_qpc - first_qpc) / max(last_refresh - first_refresh, 1)
    out = {}
    for r in rows:
        shown, qpc = int(r["shown_id"]), int(r["sync_qpc"])
        if qpc and shown in frame_of:
            behind = int(r["sync_refresh"]) - int(r["shown_refresh"])
            out.setdefault(frame_of[shown], (qpc - behind * period) / 1e7)
    return out, "screen"


def video_times(path):
    out = subprocess.run([tool("ffprobe"), "-v", "error", "-select_streams", "v:0", "-show_entries",
                          "packet=pts_time", "-of", "csv=p=0", str(path)], capture_output=True, text=True,
                         check=True).stdout.split()
    return [float(v.rstrip(",")) for v in out]


def audio_samples(path):
    """Mono samples, and a function giving each one's time on the clip's
    timeline: every decoded frame is placed at its own timestamp, as a player
    does. Decoded samples laid end to end would lose any gap between frames."""
    info = json.loads(subprocess.run([tool("ffprobe"), "-v", "error", "-select_streams", "a:0", "-of", "json",
                                      "-show_entries", "frame=pts_time,nb_samples:stream=sample_rate", str(path)],
                                     capture_output=True, check=True).stdout)
    if not info.get("streams") or int(info["streams"][0]["sample_rate"]) != RATE:
        sys.exit(f"{path}: no {RATE} Hz audio track")
    raw = subprocess.run([tool("ffmpeg"), "-v", "error", "-i", str(path), "-map", "0:a:0", "-ac", "1",
                          "-f", "f32le", "-"], capture_output=True, check=True).stdout
    samples = array.array("f", raw)
    starts, times, total = [], [], 0
    for frame in info["frames"]:
        starts.append(total)
        times.append(float(frame["pts_time"]))
        total += int(frame["nb_samples"])
    if total != len(samples):
        sys.exit(f"{path}: {len(samples)} samples decoded for frames holding {total}")

    def time_of(index):
        k = bisect.bisect_right(starts, index) - 1
        return times[k] + (index - starts[k]) / RATE

    return samples, time_of


def onsets(samples):
    """Sample index of each click: where it correlates best with the burst."""
    wave = [math.sin(2 * math.pi * TONE_HZ * (n + 0.5) / RATE) for n in range(BURST)]
    peak = max((abs(v) for v in samples), default=0.0)
    if peak < 0.005:
        return [], peak
    threshold, found, i = peak * 0.35, [], 0
    while i < len(samples):
        if abs(samples[i]) < threshold:
            i += 1
            continue
        lo, hi = max(i - 200, 0), min(i + 200, len(samples) - BURST)
        if hi > lo:
            score = lambda lag: abs(sum(w * samples[lag + n] for n, w in enumerate(wave)))
            # Neighbouring lags a quarter wave apart score alike: take the
            # earliest that reaches nearly the best.
            scores = [(lag, score(lag)) for lag in range(lo, hi)]
            best = max(s for _, s in scores)
            found.append(next(lag for lag, s in scores if s >= 0.985 * best))
        i += RATE // 4
    return found, peak


def clip_offset(clip, markers, screen, clicks):
    if len(set(markers)) * 2 < len(markers):
        sys.exit(f"{clip}: most frames repeat the same picture (was the screen locked or off?): "
                 "sound cannot be compared with this video")
    pts = video_times(clip)
    if len(pts) != len(markers):
        sys.exit(f"{clip}: {len(pts)} video packets for {len(markers)} markers")
    mapping, last = [], None
    for time, number in zip(pts, markers):
        if number != last and number in screen:
            mapping.append(time - screen[number])
        last = number
    # The mean, not the median: frames of a source at the clip's own rate land
    # in two positions a frame apart, and a median jumps between them.
    offset = statistics.mean(mapping)
    spread = statistics.quantiles(mapping, n=10)
    samples, time_of = audio_samples(clip)
    found, peak = onsets(samples)
    played = sorted(clicks)
    rows = []
    for index in found:
        heard = time_of(index)
        expected = heard - offset
        k = bisect.bisect_left(played, expected)
        near = min((c for c in played[max(k - 1, 0):k + 1]), key=lambda c: abs(c - expected), default=None)
        if near is not None and abs(near - expected) < 0.2:
            rows.append((heard, (expected - near) * 1000))
    return {"frames_mapped": len(mapping), "video_spread_ms": [(spread[0] - offset) * 1000, (spread[-1] - offset) * 1000],
            "peak": peak, "clicks": rows,
            "audio_seconds": len(samples) / RATE, "video_seconds": pts[-1] - pts[0] + 1 / 60}


def summary(errors, times):
    mean = sum(errors) / len(errors)
    spread = statistics.pstdev(errors)
    slope = 0.0
    if len(errors) > 2:
        t0 = sum(times) / len(times)
        slope = (sum((t - t0) * (e - mean) for t, e in zip(times, errors))
                 / sum((t - t0) ** 2 for t in times))
    return mean, spread, min(errors), max(errors), slope


def trials(results, wanted):
    data = json.loads((results / "results.json").read_text(encoding="utf-8"))
    for trial in data["trials"]:
        folder = results / f"{trial['load']}-{trial['condition']}-{trial['repetition']}"
        if not trial["saves"]:
            continue
        files = {p.stat().st_size: p for p in folder.rglob("*.mp4")}
        screen, reference = video_reference(folder / "frames.csv", wanted)
        clicks = [int(r["played_qpc"]) / 1e7 for r in csv.DictReader((folder / "clicks.csv").open(encoding="utf-8"))]
        for save in trial["saves"]:
            clip = files.get(save["clip"]["bytes"])
            if clip is None:
                sys.exit(f"{folder}: a clip is missing (run the benchmark with --keep-clips)")
            found = clip_offset(clip, save["clip"]["markers"], screen, clicks)
            yield trial, clip, {"video_reference": reference, **found}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("results", nargs="+", type=Path)
    parser.add_argument("--json", type=Path)
    parser.add_argument("--video", choices=["screen", "present"], default="screen")
    args = parser.parse_args()
    out = []
    for results in args.results:
        for trial, clip, found in trials(results.resolve(), args.video):
            row = {"run": results.name, "condition": trial["condition"], "repetition": trial["repetition"],
                   "clip": clip.name, **found}
            out.append(row)
            label = f"{results.name} {trial['condition']}{trial['repetition']}"
            if not found["clicks"]:
                print(f"{label}: no clicks found (peak level {found['peak']:.4f})")
                continue
            mean, spread, low, high, slope = summary([e for _, e in found["clicks"]], [t for t, _ in found["clicks"]])
            print(f"{label} [{found['video_reference']}]: sound {mean:+6.1f} ms (sd {spread:4.1f}, {low:+.1f} to {high:+.1f}; "
                  f"drift {slope:+.3f} ms/s) over {len(found['clicks'])} clicks; video frames within "
                  f"{found['video_spread_ms'][0]:+.1f}/{found['video_spread_ms'][1]:+.1f} ms; "
                  f"audio {found['audio_seconds']:.2f} s, video {found['video_seconds']:.2f} s")
    if args.json:
        args.json.write_text(json.dumps(out, indent=1), encoding="utf-8")


if __name__ == "__main__":
    main()
