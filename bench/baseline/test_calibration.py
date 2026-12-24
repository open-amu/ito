"""A fast synthetic ceiling or a quiet idle tail cannot pass as useful work."""

import unittest

from bench.baseline.calibration import NS, duration, limited, measure, verdict
from bench.baseline.budget import GIB, RATE_LIMIT
from bench.baseline.rounds import TrialFailure


class Windows(unittest.TestCase):
    def test_window_uses_observed_deltas_and_exact_overhead_limit(self):
        timeline = [dict(second=i, elapsed_ns=i * NS, accepted_bytes=100 * i, sample_ns=5_000_000)
                    for i in range(3)]
        self.assertEqual(measure(timeline, 1, 2)["goodput"], 100)
        timeline[-1]["sample_ns"] += 1
        with self.assertRaisesRegex(TrialFailure, "sampling"):
            measure(timeline, 1, 2)
        timeline[-1]["accepted_bytes"] = 99
        with self.assertRaisesRegex(TrialFailure, "integrity"):
            measure(timeline, 1, 2)

    def test_only_a_stable_duration_and_stable_ratio_qualify(self):
        self.assertTrue(verdict(100, 100, 102, 100)["short"])
        self.assertFalse(verdict(100, 100, 103, 100)["short"])
        self.assertTrue(verdict(97, 100, 97, 100)["short"])
        self.assertFalse(verdict(96, 100, 96, 100)["short"])
        for seconds in (299, 300, 599, 600, 601):
            self.assertEqual(duration(seconds * 2 * GIB, GIB), min(seconds, 600))

    def test_both_the_source_and_target_limit_must_leave_headroom(self):
        self.assertFalse(limited(80, 100))
        self.assertTrue(limited(81, 100))
        self.assertTrue(limited(RATE_LIMIT, 2 * RATE_LIMIT))
        self.assertFalse(limited(RATE_LIMIT * 0.8, 2 * RATE_LIMIT))
