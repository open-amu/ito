"""Reject partial sender cycles, missing samples and leaked descriptors."""

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from bench.network.seeding.check import FIELDS, INTERVAL_NS, LENGTH, TWO_HOURS, assess, execute


def timeline(hours=24):
    return [
        dict(handles_before=7, handles_after=7, handles=7, uploaded_bytes=i * LENGTH,
             idle_ns=10, idle_cpu_ns=0, elapsed_ns=i * INTERVAL_NS, rss_kib=100)
        for i in range(1, hours * TWO_HOURS // 2 + 1)
    ]


class Assessment(unittest.TestCase):
    def test_memory_uses_only_disjoint_two_hour_windows(self):
        for hours in (24, 72):
            rows = timeline(hours)
            for row in rows[TWO_HOURS:-TWO_HOURS]:
                row["rss_kib"] = 9000
            for ending, passes in ((105, True), (106, False)):
                for row in rows[-TWO_HOURS:]:
                    row["rss_kib"] = ending
                result = assess(rows, 7, hours, False)
                self.assertEqual((result["initial_rss_kib"], result["final_rss_kib"]), (100, ending))
                self.assertEqual(result["stable"], passes)
                self.assertEqual(result["memory_within_limit"], passes)
                self.assertFalse(set(result).difference(FIELDS))

    def test_each_phase_returns_to_the_same_handle_count(self):
        for field in ("handles_before", "handles_after", "handles"):
            rows = timeline()
            rows[17][field] += 1
            result = assess(rows, 7, 24, False)
            self.assertTrue(result["memory_within_limit"])
            self.assertFalse(result["stable"])
            self.assertFalse(result["balanced"])

    def test_diagnostic_never_claims_a_baseline(self):
        for hours, smoke in ((2, False), (2, True), (24, True)):
            rows = timeline(hours)
            self.assertEqual(assess(rows[:2] if smoke else rows, 7, hours, smoke),
                             {"diagnostic": True, "balanced": True})

    def test_missing_or_duplicate_samples_and_incomplete_uploads_are_invalid(self):
        with self.assertRaises(ValueError):
            assess(timeline()[:-1], 7, 24, False)
        for field, value in (("elapsed_ns", INTERVAL_NS), ("elapsed_ns", 3 * INTERVAL_NS),
                             ("uploaded_bytes", 2 * LENGTH - 1), ("idle_ns", 0),
                             ("idle_cpu_ns", -1)):
            rows = timeline()
            rows[1][field] = value
            with self.assertRaises(ValueError):
                assess(rows, 7, 24, False)

    def test_guards_run_before_launch(self):
        for count, hours in ((0, 24), (1001, 24), (100, 1), (1000, 73)):
            with self.assertRaises(ValueError):
                execute(Path("unused"), count, hours)


if __name__ == "__main__":
    unittest.main()
