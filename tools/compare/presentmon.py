"""PresentMon's view of benchmark trials (ADR-043).

    python -I presentmon.py RESULTS TRACE.csv [--json OUT]

RESULTS is an `otomachi-bench run` folder; TRACE.csv is PresentMon's output
(tools/profiling/Start-PresentMon.ps1) recorded while it ran. Each trial's rows
are taken by process id inside its measured window, on the QPC clock.

For the load: presented and displayed frames, frame times, the software
estimate of the time from Present to the screen (not input latency), GPU time
per frame and presentation mode. For Windows' compositor (dwm.exe) and for the
recorder: how much GPU time their presents used per second of the window.
Differences between conditions are paired by repetition, with a 95 % bootstrap
interval of the mean; "clear" differences need an interval without zero.
"""
import argparse
import collections
import csv
import ctypes
import json
import random
import statistics
import sys
from pathlib import Path


def ticks_per_count():
    """100 ns ticks per QPC count, as PresentMon's --qpc_time counts them."""
    frequency = ctypes.c_int64()
    ctypes.windll.kernel32.QueryPerformanceFrequency(ctypes.byref(frequency))
    return 10_000_000 / frequency.value


def number(value):
    return None if value in ("NA", "", None) else float(value)


def percentile(values, share):
    ordered = sorted(values)
    return ordered[min(int(share * len(ordered)), len(ordered) - 1)]


def low1_fps(intervals):
    worst = sorted(intervals, reverse=True)[: max(len(intervals) // 100, 1)]
    return 1000 / statistics.mean(worst)


class TraceRows:
    """Rows by process id, ordered by present time in 100 ns ticks."""

    def __init__(self, path, scale):
        self.by_process = collections.defaultdict(list)
        with open(path, encoding="utf-8-sig", newline="") as file:
            for row in csv.DictReader(file):
                row["ticks"] = float(row["TimeInQPC"]) * scale
                self.by_process[int(row["ProcessID"])].append(row)
        self.names = {pid: rows[0]["Application"] for pid, rows in self.by_process.items()}
        for rows in self.by_process.values():
            rows.sort(key=lambda r: r["ticks"])
        every = [r["ticks"] for rows in self.by_process.values() for r in rows]
        self.span = (min(every), max(every)) if every else (0, 0)

    def window(self, pid, start, end):
        return [r for r in self.by_process.get(pid, []) if start <= r["ticks"] < end]

    def named(self, name, start, end):
        return [r for pid, who in self.names.items() if who.lower() == name
                for r in self.window(pid, start, end)]


def total(rows, column):
    return sum(number(r[column]) or 0.0 for r in rows)


def load_metrics(rows, seconds):
    intervals = [v for r in rows if (v := number(r["MsBetweenPresents"])) is not None]
    displayed = [r for r in rows if number(r["MsUntilDisplayed"]) is not None]
    on_screen = [v for r in displayed if (v := number(r["MsBetweenDisplayChange"])) is not None]
    until = [number(r["MsUntilDisplayed"]) for r in displayed]
    gpu = [v for r in rows if (v := number(r["MsGPUBusy"])) is not None]
    wait = [v for r in rows if (v := number(r["MsGPUWait"])) is not None]
    modes = collections.Counter(r["PresentMode"] for r in rows)
    return {
        "presented_fps": len(rows) / seconds,
        "displayed_fps": len(displayed) / seconds,
        "frame_ms_p99": percentile(intervals, 0.99),
        "low1_fps": low1_fps(intervals),
        "screen_ms_p99": percentile(on_screen, 0.99) if on_screen else None,
        "screen_low1_fps": low1_fps(on_screen) if on_screen else None,
        "present_to_screen_ms": statistics.median(until) if until else None,
        "present_to_screen_ms_p95": percentile(until, 0.95) if until else None,
        "gpu_ms_per_frame": statistics.median(gpu) if gpu else None,
        # Share of the window the load's own GPU work took, and its idle gaps.
        "gpu_busy_percent": total(rows, "MsGPUBusy") / (seconds * 10),
        # The mean frame period, split in the load's own GPU work and the rest:
        # a longer first part is slower rendering, a longer rest is waiting.
        "own_ms_per_frame": total(rows, "MsGPUBusy") / len(rows),
        "rest_ms_per_frame": (seconds * 1000 - total(rows, "MsGPUBusy")) / len(rows),
        "gpu_wait_ms_per_frame": statistics.mean(wait) if wait else None,
        "present_modes": {mode: round(100 * n / len(rows), 1) for mode, n in modes.items()},
        "hybrid_presents_percent": 100 * sum(r["HybridPresent"] == "1" for r in rows) / len(rows),
    }


def other_metrics(rows, seconds):
    return {
        "presents_per_second": len(rows) / seconds,
        "gpu_ms_per_second": total(rows, "MsGPUBusy") / seconds,
        "video_ms_per_second": total(rows, "MsVideoBusy") / seconds,
    }


def interval(values):
    rnd = random.Random(1)
    boot = sorted(statistics.mean(rnd.choice(values) for _ in values) for _ in range(10000))
    return boot[250], boot[9749]


FIGURES = [("presented_fps", "load presented fps"), ("displayed_fps", "load displayed fps"),
           ("low1_fps", "load 1% low fps"), ("frame_ms_p99", "load frame p99 ms"),
           ("screen_ms_p99", "on-screen interval p99 ms"), ("screen_low1_fps", "on-screen 1% low fps"),
           ("present_to_screen_ms", "present to screen ms (software estimate)"),
           ("gpu_ms_per_frame", "load GPU ms per frame"), ("gpu_busy_percent", "load GPU busy %"),
           ("own_ms_per_frame", "frame period: load's own GPU work ms"),
           ("rest_ms_per_frame", "frame period: not on the GPU ms"),
           ("dwm.gpu_ms_per_second", "dwm GPU ms/s"), ("dwm.presents_per_second", "dwm presents/s"),
           ("recorder.gpu_ms_per_second", "recorder present GPU ms/s")]


ORDER = ["A", "B", "Acquire", "Retain", "Convert", "Prepared", "Still", "C", "Wide", "D",
         "Mid", "Dense", "HighAll", "Split", "E"]
# Each pair is "base-other"; a pair without trials is skipped.
PAIRS = ("A-B,A-C,A-D,A-E,C-D,D-E,A-Acquire,Acquire-Retain,Retain-Convert,"
         "Convert-D,A-Prepared,Prepared-Still,Still-D,D-Wide,D-Dense,D-Mid,"
         "D-HighAll,D-Split,HighAll-Split")


def value(row, key):
    if "." in key:
        group, name = key.split(".")
        return row[group][name]
    return row["load"][key]


def summarise(rows, pairs):
    present = {r["condition"] for r in rows}
    conditions = [c for c in ORDER if c in present] + sorted(present - set(ORDER))
    print(f"{'figure':42}" + "".join(f"{c:>10}" for c in conditions))
    for key, label in FIGURES:
        cells = []
        for c in conditions:
            values = [v for r in rows if r["condition"] == c and (v := value(r, key)) is not None]
            cells.append(f"{statistics.mean(values):10.2f}" if values else f"{'-':>10}")
        print(f"{label:42}" + "".join(cells))
    by_rep = collections.defaultdict(dict)
    for r in rows:
        by_rep[r["load_name"], r["repetition"]][r["condition"]] = r
    for base, other in pairs:
        both = [v for v in by_rep.values() if base in v and other in v]
        if not both:
            continue
        print(f"\n{other} minus {base}, {len(both)} pairs (mean [95% CI])")
        for key, label in FIGURES:
            diffs = [value(v[other], key) - value(v[base], key) for v in both
                     if value(v[other], key) is not None and value(v[base], key) is not None]
            if diffs:
                lo, hi = interval(diffs)
                mark = "" if len(diffs) < 3 or lo <= 0 <= hi else "  clear"
                print(f"   {label:40}{statistics.mean(diffs):+9.2f} [{lo:+.2f}, {hi:+.2f}]{mark}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("results", type=Path)
    parser.add_argument("trace", type=Path)
    parser.add_argument("--json", type=Path)
    parser.add_argument("--pairs", default=PAIRS, help="comma-separated base-other pairs")
    args = parser.parse_args()
    data = json.loads((args.results / "results.json").read_text(encoding="utf-8"))
    trace = TraceRows(args.trace, ticks_per_count())
    rows, outside = [], 0
    for t in data["trials"]:
        window = (t.get("trace") or {}).get("window_ticks")
        if not window:
            sys.exit("these results have no QPC windows: run them with the current otomachi-bench")
        start, end = window
        load = trace.window(t["trace"]["workload_pid"], start, end)
        if not load or trace.span[0] > start or trace.span[1] < end:
            outside += 1
            continue
        seconds = (end - start) / 1e7
        recorder = t["trace"].get("recorder_pid")
        rows.append({"load_name": t["load"], "condition": t["condition"], "repetition": t["repetition"],
                     "seconds": seconds, "errors": t["errors"], "load": load_metrics(load, seconds),
                     "dwm": other_metrics(trace.named("dwm.exe", start, end), seconds),
                     "recorder": other_metrics(trace.window(recorder, start, end) if recorder else [], seconds)})
    print(f"{len(rows)} trials inside the trace; {outside} outside it or without presents")
    failed = [r for r in rows if r["errors"]]
    if failed:
        print(f"excluded for errors: {[(r['condition'], r['repetition'], r['errors'][0]) for r in failed]}")
    rows = [r for r in rows if not r["errors"]]
    modes = collections.defaultdict(set)
    for r in rows:
        modes[r["condition"]].update(m for m, share in r["load"]["present_modes"].items() if share >= 1)
    print("presentation modes (1% or more):", {c: sorted(m) for c, m in modes.items()})
    print("hybrid (cross-adapter) presents %:",
          {c: round(statistics.mean(r["load"]["hybrid_presents_percent"] for r in rows if r["condition"] == c), 1)
           for c in sorted(modes)})
    for name in sorted({r["load_name"] for r in rows}):
        print(f"\n== load {name}")
        summarise([r for r in rows if r["load_name"] == name],
                  [tuple(pair.split("-")) for pair in args.pairs.split(",")])
    if args.json:
        args.json.write_text(json.dumps(rows, indent=1), encoding="utf-8")


if __name__ == "__main__":
    main()
