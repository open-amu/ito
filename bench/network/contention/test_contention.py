"""A successful helper exit says nothing about transfer progress or offer completeness."""

from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from bench.baseline.rounds import TrialFailure
from bench.network.contention.arrivals import collect, distribution
from bench.network.contention.check import FIELDS, assess, execute


def sample(value):
    return dict(accepted_bytes=value, upload_bytes=value, meter_bytes=value, batches=[1, value],
                elapsed_ns=value * 100, service_ns=value * 90, sample_ns=0)


def evidence():
    return dict(timeline=[sample(0), sample(1), sample(2)], length=10, warmup=1,
                meter_bytes=2, controls={"completed": 1}, playback={"completed": 1})


class Readback(unittest.TestCase):
    def test_progress_excludes_warmup_and_empty_owner_turns(self):
        values = evidence()
        result = assess(values, "control")
        self.assertTrue(result["valid"])
        self.assertEqual(result["owner_busy_ns"], 90)
        self.assertFalse(set(result).difference(FIELDS))
        for field in ("accepted_bytes", "upload_bytes", "batches"):
            values = evidence()
            values["timeline"][2][field] = values["timeline"][1][field]
            self.assertFalse(assess(values, "control")["valid"])
        values = evidence()
        values["meter_bytes"] = 1
        self.assertFalse(assess(values, "control")["upload_progress"])

    def test_idle_and_expensive_sampling_are_not_valid_speed_measurements(self):
        for workload in ("controls", "playback"):
            values = evidence()
            values[workload]["completed"] = 0
            self.assertFalse(assess(values, "control")["valid"])
        values = evidence()
        values["timeline"][1]["sample_ns"] = 1
        self.assertTrue(assess(values, "control")["sampling_ok"])
        values["timeline"][1]["sample_ns"] = 2
        with self.assertRaisesRegex(TrialFailure, "^sampling$"):
            assess(values, "control")
        smoke = assess(values, "control", smoke=True)
        self.assertFalse(smoke["sampling_ok"])
        self.assertFalse(smoke["valid"])

    def test_unoffered_modes_may_not_upload(self):
        with self.assertRaises(ValueError):
            assess(evidence(), "download")
        for workload in ("unbounded", "public"):
            with self.assertRaises(ValueError):
                execute(Path("unused"), workload, False)


class FixedArrivals(unittest.TestCase):
    def read(self, rows, control=False, seconds=1, warmup=0):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "capture"
            path.write_text("\n".join(rows) + "\n", encoding="ascii")
            return collect(path, seconds, control, warmup)

    def test_raw_clock_and_steady_samples_have_separate_counts(self):
        rows = [f"{i} 0 3 0 10 0" for i in range(4)]
        rows.extend(["4 3 0 7 9 0", "5 0 1 0 2 0", "6 0 2 0 1000000000 0", "7 0 3 0 1 0"])
        report = self.read(rows, seconds=2, warmup=1)
        self.assertEqual(len(report["arrivals"]), 8)
        self.assertEqual((report["warmup_offered"], report["offered"]), (4, 4))
        self.assertEqual((report["completed"], report["timeouts"], report["missing"],
                          report["rejected"]), (1, 1, 1, 1))
        self.assertEqual(report["playback_ns"], {"count": 1, "p50": 9, "p95": 9})
        self.assertFalse(set(report).difference(FIELDS))

    def test_only_a_settled_action_changes_the_next_intent(self):
        rows = [f"{i} 0 1 0 3 0" for i in range(100)]
        rows[1] = "1 0 2 1 1000000000 1"
        rows[5] = "5 0 0 1 3 0"
        result = self.read(rows, control=True)
        self.assertEqual(result["timeouts"], 1)
        self.assertEqual(result["pause_ns"]["p50"], 10**9)
        self.assertEqual(result["acceptance_ns"]["count"], 2)
        rows[5] = "5 0 0 1 3 1"
        with self.assertRaises(ValueError):
            self.read(rows, control=True)

    def test_missing_duplicate_and_impossible_rows_are_rejected(self):
        rows = [f"{i} 1 0 5 7 0" for i in range(3)]
        for ending in ([], [rows[-1]], ["3 1 0 8 7 0"], ["3 1 4 0 7 0"], ["3 1 1 0 3 1"]):
            with self.assertRaises(ValueError):
                self.read(rows + ending)

    def test_nearest_rank_and_no_fabricated_percentiles(self):
        self.assertEqual(distribution([]), {"count": 0})
        self.assertEqual(distribution(range(1, 1000)),
                         {"count": 999, "p50": 500, "p95": 950})
        self.assertEqual(distribution(range(1, 1001)),
                         {"count": 1000, "p50": 500, "p95": 950, "p99": 990})
        self.assertEqual(distribution(range(1, 1002))["p99"], 991)

    def test_p99_requires_a_thousand_samples_per_phase_after_warmup(self):
        rows = [f"{i} 0 0 1 2 {1 - i % 2}" for i in range(1100)]
        result = self.read(rows, control=True, seconds=11, warmup=1)
        self.assertEqual(result["acceptance_ns"]["count"], 1000)
        self.assertEqual(result["acceptance_ns"]["p99"], 1)
        self.assertEqual(result["pause_ns"]["count"], 500)
        self.assertNotIn("p99", result["pause_ns"])
        rows = [f"{i} 0 0 1 2 0" for i in range(1000)]
        result = self.read(rows, seconds=250, warmup=1)
        self.assertEqual(result["playback_ns"]["count"], 996)
        self.assertNotIn("p99", result["playback_ns"])


if __name__ == "__main__":
    unittest.main()
