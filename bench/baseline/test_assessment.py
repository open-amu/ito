"""Synthetic time lines and complete round groups exercise the real archive schema."""

from dataclasses import replace
import unittest

from bench.baseline import assessment, groups, report
from bench.baseline.budget import GIB, RATE_LIMIT


def assess(name, rows, ceiling=1000):
    result = assessment.assess(groups.GROUPS[name], rows, ceiling)
    report.numeric(result, assessment.SUMMARY)
    return result


def timeline(short, long, duration):
    # The windows intersect for 15 seconds. The long rate begins at t=60.
    # Use a multiple of three so the short rate has no rounding loss.
    early = (4 * short - long) // 3
    return {"timeline": [
        dict(second=second, elapsed_ns=second * 10**9, sample_ns=100,
             accepted_bytes=early * min(second, 60) + long * max(0, second - 60))
        for second in range(61 + duration)
    ]}


def calibrate(short_a, short_b, duration):
    first = timeline(short_a, 300, 600)
    second = timeline(short_b, 300, duration)
    result = assessment.assess(groups.CALIBRATION, [dict(bare=first, managed=second)])
    report.numeric(result, assessment.SUMMARY)
    return result


class Calibration(unittest.TestCase):
    def test_both_paths_must_fit_three_percent_and_the_ratio_may_change_two_points(self):
        result = calibrate(300, 306, 300)
        self.assertTrue(result["short"])
        self.assertEqual(result["long_seconds"], 300)
        self.assertEqual(result["paths"]["managed"]["short_rate"], 306)
        self.assertEqual(result["paths"]["bare"]["long_rate"], 300)
        self.assertEqual(result["peak"], 306)
        self.assertTrue(calibrate(291, 291, 600)["short"])
        self.assertTrue(calibrate(309, 309, 600)["short"])
        unstable = calibrate(312, 312, 600)
        self.assertFalse(unstable["short"])
        self.assertFalse(unstable["paths"]["bare"]["within_tolerance"])
        self.assertFalse(calibrate(300, 309, 600)["short"])

    def test_insufficient_space_never_authorizes_a_short_session(self):
        result = calibrate(300, 300, 299)
        self.assertEqual(result, {"long_seconds": 299, "decision": "diagnostic"})


class Comparisons(unittest.TestCase):
    def test_all_four_metrics_are_reported_with_a_separate_build_comparison(self):
        rows = []
        for i in range(5):
            sample = dict(goodput=98 + i, cpu_per_gib=50, write_amplification=2, rss=100)
            rows.append(dict(bare=sample, managed=dict(sample, cpu_per_gib=60), reference=sample))
        result = assess("download-1m-1", rows)
        self.assertEqual(result["baseline_decision"], "pass")
        self.assertEqual(result["decision"], "regression")
        self.assertEqual(result["ratios"]["cpu_per_gib"]["decision"], "regression")
        self.assertEqual(result["baseline"]["cpu_per_gib"]["decision"], "observed")
        for path in result["paths"].values():
            self.assertEqual(set(path), {"goodput", "cpu_per_gib", "write_amplification", "rss"})
            self.assertEqual(path["goodput"]["median"], 100)
            self.assertEqual(path["goodput"]["mad"], 1)
            self.assertEqual(path["goodput"]["relative_mad"], 0.01)

    def test_both_limits_need_headroom_and_limited_results_keep_their_measurements(self):
        for limit, ceiling in ((100, 100), (RATE_LIMIT, 2 * RATE_LIMIT)):
            for speed in (0.8 * limit, 0.8 * limit + 1):
                rows = [dict(bare=dict(goodput=speed), managed=dict(goodput=speed))] * 5
                result = assess("download-4m-4", rows, ceiling)
                self.assertEqual(result["decision"], "pass" if speed == 0.8 * limit else "source_limited")
                self.assertEqual(result["paths"]["bare"]["goodput"]["median"], speed)

    def test_zero_and_missing_writes_are_distinct_and_neither_proves_a_gain(self):
        rows = [dict(bare=dict(goodput=10), managed=dict(goodput=10, write_amplification=0),
                     reference=dict(goodput=10, write_amplification=3)) for _ in range(5)]
        del rows[-1]["reference"]["write_amplification"]
        result = assess("seed-1m-1-hot", rows)
        first = result["paths"]["reference"]["write_amplification"]
        self.assertEqual(first, {"samples": 4, "available": False, "zeros": 0})
        second = result["paths"]["managed"]["write_amplification"]
        self.assertEqual(second, {"samples": 5, "available": True, "zeros": 5, "median": 0, "mad": 0})
        self.assertEqual(result["ratios"]["write_amplification"], {"decision": "unavailable"})

    def test_playback_can_pass_the_native_limit_and_regress_against_the_previous_build(self):
        row = {name: dict(starts_p95=first, seeks_p95=200, tickets_p95=200, tails_p95=200)
               for name, first in (("bare", 200), ("managed", 150), ("reference", 100))}
        result = assess("play-v1-1024k-hot", [row] * 5)
        self.assertEqual(result["baseline"]["starts_p95"]["decision"], "pass")
        self.assertEqual(result["ratios"]["starts_p95"]["decision"], "regression")
        self.assertEqual(result["reference_decision"], "regression")
        self.assertEqual(result["decision"], "regression")
        self.assertNotIn("starts_p99", result["ratios"])

    def test_a_native_playback_boundary_never_becomes_a_pass_at_the_round_limit(self):
        row = dict(bare=dict(starts_p95=100, seeks_p95=100),
                   managed=dict(starts_p95=110, seeks_p95=90))
        for count in (5, 15):
            result = assess("play-hybrid-16k-cold", [row] * count)
            self.assertEqual(result["decision"], "extend" if count == 5 else "undecided")
            self.assertEqual(result["baseline"]["seeks_p95"]["decision"], "pass")

    def test_the_previous_build_uses_window_not_chunk_and_a_partial_p99_is_not_a_ratio(self):
        rows = [dict(chunk=dict(tickets_p95=500, tails_p95=500),
                     window=dict(tickets_p95=100, tails_p95=100),
                     reference=dict(tickets_p95=100, tails_p95=100)) for _ in range(5)]
        rows[-1]["reference"]["tickets_p99"] = 100
        result = assess("read-v2-4096k-hot-64k", rows)
        self.assertEqual(result["baseline"]["tickets_p95"]["ratio"], 0.2)
        self.assertEqual(result["ratios"]["tickets_p95"]["ratio"], 1)
        self.assertEqual(result["ratios"]["tickets_p99"]["decision"], "unavailable")

    def test_pause_stop_and_fault_latency_cannot_hide_behind_successful_admission(self):
        for scenario, metric in (("control-real", "paused_p95_ns"), ("control-fake", "stop_p95_ns"),
                                 ("fault-import", "stopped_ns"), ("recheck-1m-owner-25", "remove_to_stop_ns")):
            row = dict(managed={"admission_pass": 1, metric: 150}, reference={metric: 100})
            with self.subTest(scenario=scenario):
                self.assertEqual(assess(scenario, [row] * 5)["decision"], "regression")

    def test_valid_contention_uses_only_the_measured_window_and_supported_percentiles(self):
        trial = timeline(GIB, GIB, 1)
        trial.update(warmup=60, seconds=61, cpu_ns=10**9, disk_bytes=GIB, rss=100, valid=True,
                     playback={"playback_ns": dict(count=240, p95=7, p99=9)})
        result = assess("load-1m-playback-owner", [dict(managed=trial)])
        metrics = result["paths"]["managed"]
        for field in ("cpu_per_gib", "write_amplification"):
            self.assertEqual(metrics[field]["median"], 1)
        self.assertIn("playback_p95_ns", metrics)
        self.assertNotIn("playback_p99_ns", metrics)

    def test_different_contention_probes_keep_distributions_without_a_speed_claim(self):
        trial = dict(valid=True, rss=100)
        rows = [dict(reference=trial, managed=dict(trial, rss=200, sampling_protocol=2))] * 5
        result = assess("load-1m-playback-owner", rows)
        self.assertEqual(result["decision"], "diagnostic")
        self.assertNotIn("ratios", result)
        self.assertEqual(result["paths"]["managed"]["rss"]["median"], 200)
        trial["sampling_protocol"] = 2
        self.assertEqual(assess("load-1m-playback-owner", rows)["decision"], "regression")

    def test_diagnostics_never_self_promote_and_incomplete_pairs_are_rejected(self):
        group = groups.GROUPS["download-4m-1"]
        smoke = assessment.assess(replace(group, smoke=True), [{}])
        self.assertEqual(smoke["decision"], "diagnostic")
        with self.assertRaises(ValueError):
            assessment.assess(group, [dict(bare={})])
        for value in (-1, float("inf"), True, "unexpected"):
            with self.assertRaises(ValueError):
                assess("fault-disk", [dict(managed=dict(stopped_ns=value))])
