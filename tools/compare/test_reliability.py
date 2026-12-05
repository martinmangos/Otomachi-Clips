"""Controlled positive and negative cases for the regression gate."""

import csv
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from reliability import analyze, gate, session_hours


class ReliabilityTests(unittest.TestCase):
    def fixture(self, traces):
        with TemporaryDirectory() as directory:
            output = Path(directory) / "resources.csv"
            with output.open("w", newline="", encoding="utf-8") as stream:
                writer = csv.writer(stream)
                writer.writerow(["role", "pid", "process_start", "phase", "elapsed_s", "interval_s", "private_mib"])
                for pid, samples in traces.items():
                    for at, private_mib in samples:
                        writer.writerow(["engine", pid, "sample-start", "capture", at, 15, private_mib])
            return analyze([output], warmup=15)

    def test_growth_fixture_fails_and_flat_fixture_passes(self):
        rules = [{
            "role": "engine", "phase": "capture", "metric": "private_mib",
            "statistic": "slope_per_hour", "maximum": 4, "minimum_samples": 3,
        }]
        flat = self.fixture({1: [(0, 20), (15, 30), (30, 30), (45, 30), (60, 30)]})
        rising = self.fixture({1: [(0, 20), (15, 30), (30, 31), (45, 32), (60, 33)]})
        self.assertEqual(gate(flat, rules), [])
        self.assertEqual(len(gate(rising, rules)), 1)
        self.assertGreater(rising[0]["metrics"]["private_mib"]["slope_per_hour"], 4)

    def test_gaps_and_restarts_are_separate_and_overlap_is_counted_once(self):
        report = self.fixture({
            1: [(0, 20), (15, 20), (30, 20), (90, 25), (105, 25)],
            2: [(15, 10), (30, 10), (45, 10)],
        })
        self.assertEqual(len(report), 3)
        measured = session_hours(report)["engine"]
        self.assertAlmostEqual(measured["accumulated"], 60 / 3600)
        self.assertAlmostEqual(measured["longest_continuous"], 30 / 3600)

    def test_gate_fails_when_an_expected_phase_is_missing(self):
        self.assertEqual(len(gate([], [{
            "role": "engine", "phase": "after_pause", "metric": "private_mib",
            "statistic": "peak", "maximum": 50, "minimum_samples": 5,
        }])), 1)


if __name__ == "__main__":
    unittest.main()
