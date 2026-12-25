"""Keep formal loopback results independent of both quota clipping and old series."""

from dataclasses import replace
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from bench.baseline import assessment, budget, coordinator, groups, plans, report, series
from bench.baseline.run import parser

MIB, GIB = 1 << 20, 1 << 30


def outcome(group, ceiling, bare, managed, reference=None):
    pair = {"bare": {"goodput": bare}, "managed": {"goodput": managed}}
    if reference is not None:
        pair["reference"] = {"goodput": reference}
    result = assessment.assess(groups.GROUPS[group], [pair] * 5, ceiling)
    report.numeric(result, assessment.SUMMARY)
    return result


class Loopback(unittest.TestCase):
    def test_formal_uploads_have_headroom_at_420_mib_per_second_but_downloads_do_not(self):
        speed = 420 * MIB
        for name in ("seed-1m-1-hot", "seed-4m-4-cold", "download-4m-1"):
            with self.subTest(name=name):
                result = outcome(name, 2 * GIB, speed, speed)
                upload = name.startswith("seed-")
                self.assertEqual(result["target_ceiling"], GIB if upload else 512 * MIB)
                self.assertEqual(result["decision"], "pass" if upload else "source_limited")

    def test_the_median_on_either_side_must_fit_both_budgets_without_rounding(self):
        for name, cap in (("seed-1m-4-cold", GIB), ("download-1m-4", 512 * MIB)):
            for source in (100, 2 * GIB):
                threshold = 0.8 * min(cap, source)
                exact = outcome(name, source, threshold, threshold)
                self.assertEqual(exact["decision"], "pass")
                for path in ("managed", "bare"):
                    rates = dict(bare=threshold, managed=threshold)
                    rates[path] += 1
                    result = outcome(name, source, **rates)
                    self.assertEqual(result["baseline_decision"], "source_limited")
                    self.assertEqual(result["paths"][path]["goodput"]["median"], threshold + 1)
                    self.assertFalse(result["extend"])

    def test_a_single_peak_does_not_reject_the_group_or_hide_a_limited_reference(self):
        group = groups.GROUPS["seed-4m-4-hot"]
        pairs = [dict(bare=dict(goodput=78), managed=dict(goodput=78)) for _ in range(5)]
        pairs[0]["managed"]["goodput"] = 81
        result = assessment.assess(group, pairs, 100)
        self.assertEqual(result["peak"], 81)
        self.assertNotEqual(result["baseline_decision"], "source_limited")
        reference = outcome(group.name, 100, 78, 78, 81)
        self.assertEqual(reference["baseline_decision"], "pass")
        self.assertEqual(reference["reference_decision"], "source_limited")
        self.assertEqual(reference["decision"], "source_limited")

    def test_the_higher_upload_limit_cannot_inflate_seed_writes_or_change_probe_caps(self):
        seeds = [group for group in groups.GROUPS.values() if group.mode == "seed"]
        self.assertEqual(len(seeds), 8)
        for group in seeds:
            self.assertEqual(group.seed_limits, (512 * MIB, GIB))
            self.assertIsNone(group.source_probe().seed_limits)
            self.assertIsNone(replace(group, smoke=True).seed_limits)
            self.assertEqual(group.peak(GIB), 2 * GIB)
        _, cost = plans.prepare(seeds, {"short": True}, budget.RATE_LIMIT, 200 * GIB, False)
        self.assertEqual(cost, 160 * GIB)
        self.assertIsNone(groups.CALIBRATION.seed_limits)


class Series(unittest.TestCase):
    def test_old_calibration_cannot_admit_a_new_formal_group_or_receive_new_calibration(self):
        host = dict(model=1, system=2, build=3, chip=4, ram=5)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            parent = root / "target/baseline/macos/legacy"
            previous = parent / "stamp"
            previous.mkdir(parents=True)
            record = dict(device=host, builds=[dict(tools={})], writes=dict(actual_bytes=17))
            summary = dict(result="complete", groups=dict(calibration=dict(short=True, peak=19)))
            (previous / "manifest.json").write_text(json.dumps(record))
            (previous / "summary.json").write_text(json.dumps(summary))
            self.assertEqual(series.previous(parent, host, {})[0], 17)
            with patch.object(coordinator, "revisions", return_value=["a" * 40]), \
                    patch.object(coordinator.preflight, "machine", return_value=host), \
                    patch.object(coordinator.manifest, "toolchain", return_value={}), \
                    patch.object(coordinator.shutil, "disk_usage", side_effect=AssertionError):
                for command in (["calibrate"], ["session", "--group", "seed-4m-4-hot"]):
                    args = parser().parse_args([*command, "--series", "legacy"])
                    with self.assertRaisesRegex(ValueError, "new series"):
                        coordinator.execute(root, args)
            fresh = parent.parent / "fresh"
            self.assertEqual(series.previous(fresh, host, {}, formal_b01=True), (0, None, 19))
            summary["b01_method"] = series.B01_METHOD
            (previous / "summary.json").write_text(json.dumps(summary))
            self.assertEqual(series.previous(parent, host, {}, formal_b01=True),
                             (17, summary["groups"]["calibration"], 19))
