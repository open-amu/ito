"""Numerical boundaries that change a benchmark verdict or add a pair of rounds."""

import unittest
from math import comb, inf, nan

from bench.baseline.stats import REGRESSION, compare, interval, latency


class Comparisons(unittest.TestCase):
    def test_five_rounds_use_extremes_and_larger_samples_use_narrowest_exact_interval(self):
        self.assertEqual(interval(range(1, 6)), {"low": 1, "high": 5, "coverage": 0.9375})
        for count in range(6, 16):
            result = interval(range(count, 0, -1))
            self.assertEqual(result["low"] + result["high"], count + 1)
            self.assertGreaterEqual(result["coverage"], 0.95)
            narrower = 1 - 2 * sum(comb(count, k) for k in range(result["low"] + 1)) / 2**count
            self.assertLess(narrower, 0.95)

    def test_path_medians_do_not_replace_pairs_or_remove_extreme_rounds(self):
        result = compare([1, 2, 3, 4, 5], [10, 4, 3, 8, 5000])
        self.assertEqual(result["ratio"], 8 / 3)
        self.assertEqual(result["paired_median"], 2)
        self.assertEqual(result["pairs"], [10, 2, 1, 2, 1000])
        self.assertEqual(result["reference"]["mad"], 1)
        self.assertEqual(result["decision"], "extend")

    def test_touching_a_bound_is_never_a_pass_even_at_the_round_cap(self):
        for count in (5, 7, 9, 11, 13, 15):
            result = compare([100] * count, [95] * count)
            self.assertEqual(result["decision"], "extend" if count < 15 else "undecided")
        self.assertEqual(compare([100] * 5, [96] * 5)["decision"], "pass")
        self.assertEqual(compare([100] * 5, [94] * 5)["decision"], "fail")

    def test_noise_alone_can_request_another_two_rounds_but_never_sixteen(self):
        for delta, verdict in ((5, "observed"), (6, "extend")):
            samples = [100 - delta] * 2 + [100] + [100 + delta] * 2
            for a, b in ((samples, [100] * 5), ([100] * 5, samples)):
                self.assertEqual(compare(a, b, "wan")["decision"], verdict)
        self.assertEqual(compare(samples * 3, samples * 3)["decision"], "pass")

    def test_regression_and_improvement_respect_each_metrics_direction(self):
        for metric, bound in REGRESSION.items():
            for factor, expected in [(1, "stable"), (bound, "extend"),
                                     (round(2 - bound, 6), "extend"),
                                     (0.8 if bound < 1 else 1.2, "regression"),
                                     (1.2 if bound < 1 else 0.8, "improvement")]:
                with self.subTest(metric=metric, factor=factor):
                    self.assertEqual(compare([1] * 5, [factor] * 5, metric)["decision"], expected)

    def test_invalid_or_partial_groups_cannot_supply_a_verdict(self):
        for bad in ([], [1] * 4, [1] * 16, [1] * 6, *([1] * 4 + [v] for v in
                    (nan, inf, -1, 0, True, "1"))):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                compare([1] * 5, bad)
        for size in (4, 16):
            with self.assertRaises(ValueError):
                interval([1] * size)

    def test_p99_requires_a_thousand_observations_in_one_run(self):
        self.assertEqual(latency(range(999)), {"p50": 499, "p95": 949})
        self.assertEqual(latency(range(1000, 0, -1)), {"p50": 500, "p95": 950, "p99": 990})
        for samples in ([], [nan], [-1]):
            with self.assertRaises(ValueError):
                latency(samples)
