"""Describe contiguous process samples and optionally enforce a measured budget."""

import argparse
import csv
import json
import math
from collections import defaultdict
from pathlib import Path
from statistics import mean


METRICS = ("private_mib", "working_set_mib", "handles", "threads", "cpu_core_pct")


def finite(value):
    number = float(value)
    if not math.isfinite(number) or number < 0:
        raise ValueError(f"invalid measurement {value}")
    return number


def percentile(values, probability):
    if not values:
        return None
    ordered = sorted(values)
    rank = (len(ordered) - 1) * probability
    lo, hi = math.floor(rank), math.ceil(rank)
    return ordered[lo] + (ordered[hi] - ordered[lo]) * (rank - lo)


def series_summary(samples, metric):
    pairs = [(t, finite(row[metric])) for t, row in samples if row.get(metric)]
    times = [t for t, _ in pairs]
    values = [value for _, value in pairs]
    slope = None
    if len(values) > 1:
        t_mid, value_mid = mean(times), mean(values)
        variance = sum((t - t_mid) ** 2 for t in times)
        if variance:
            slope = sum((t - t_mid) * (value - value_mid) for t, value in pairs) / variance * 3600
    return {
        "samples": len(values),
        "p50": percentile(values, 0.5),
        "p95": percentile(values, 0.95),
        "p99": percentile(values, 0.99),
        "peak": max(values, default=None),
        "delta": values[-1] - values[0] if values else None,
        "slope_per_hour": slope,
    }


def segments(path):
    current = {}
    with path.open(encoding="utf-8-sig", newline="") as stream:
        for row in csv.DictReader(stream):
            key = (row["role"], row["pid"], row["process_start"], row["phase"])
            elapsed = finite(row["elapsed_s"])
            interval = finite(row["interval_s"])
            segment = current.setdefault(key, [])
            if segment and not 0 < elapsed - segment[-1][0] <= interval * 2:
                yield key, segment
                segment = current[key] = []
            segment.append((elapsed, row))
    yield from current.items()


def analyze(paths, warmup):
    report = []
    for session, path in enumerate(paths, start=1):
        for (role, pid, _, phase), rows in segments(path):
            start = rows[0][0]
            window = [(t, row) for t, row in rows if t - start >= warmup]
            report.append({
                "session": session,
                "role": role,
                "pid": int(pid),
                "phase": phase,
                "start_s": start,
                "end_s": rows[-1][0],
                "observed_s": rows[-1][0] - start,
                "warmup_s": warmup,
                "metrics": {name: series_summary(window, name) for name in METRICS},
            })
    return report


def gate(report, rules):
    failures = []
    for rule in rules:
        role, phase, metric = (rule[key] for key in ("role", "phase", "metric"))
        statistic, maximum = rule["statistic"], finite(rule["maximum"])
        watched = [segment for segment in report
                   if segment["role"] == role and segment["phase"] == phase]
        if not watched:
            failures.append(f"{role}/{phase}: no matching sessions")
        for segment in watched:
            sample = segment["metrics"][metric]
            count = sample["samples"]
            value = sample[statistic]
            label = f"{role}/{phase}/{segment['pid']} {metric}.{statistic}"
            if count < int(rule["minimum_samples"]) or value is None:
                failures.append(f"{label}: insufficient evidence ({count} samples)")
            elif value > maximum:
                failures.append(f"{label}: {value:.3f} > {maximum:g}")
    return failures


def session_hours(report):
    sessions = defaultdict(list)
    for segment in report:
        sessions[segment["role"], segment["session"]].append((segment["start_s"], segment["end_s"]))
    by_role = {}
    for (role, _), intervals in sessions.items():
        stats = by_role.setdefault(role, {"accumulated": 0.0, "longest_continuous": 0.0})
        start, end = sorted(intervals)[0]
        for left, right in sorted(intervals)[1:]:
            if left > end:
                stats["accumulated"] += (end - start) / 3600
                start, end = left, right
            else:
                end = max(end, right)
        stats["accumulated"] += (end - start) / 3600
        continuous = max((right - left) / 3600 for left, right in intervals)
        stats["longest_continuous"] = max(continuous, stats["longest_continuous"])
    return by_role


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("resources", nargs="+", type=Path)
    parser.add_argument("--warmup-s", required=True, type=finite)
    parser.add_argument("--budgets", type=Path, help="JSON rules calibrated on comparable runs")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    try:
        report = analyze(list(dict.fromkeys(path.resolve() for path in args.resources)), args.warmup_s)
        if not report:
            raise ValueError("no resource samples")
        rules = json.loads(args.budgets.read_text(encoding="utf-8-sig")) if args.budgets else []
        failures = gate(report, rules)
        with args.out.open("x", encoding="utf-8") as output:
            json.dump({"segments": report, "hours": session_hours(report), "failures": failures}, output, indent=2)
        for failure in failures:
            print(failure)
        return int(bool(failures))
    except (OSError, TypeError, KeyError, ValueError) as err:
        parser.error(str(err))


if __name__ == "__main__":
    raise SystemExit(main())
