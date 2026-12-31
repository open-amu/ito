"""A diagnostic requires exact coverage of every file in every paired arm."""

import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from bench.file_io import reopen


def row(count, arm):
    widths = [128] * (count // 128) + ([count % 128] if count % 128 else [])
    return {
        "files": count, "verified": count, "block_bytes": 16384, "batch": 128, "arm": arm,
        "prepare_ns": 7000, "cpu_100ns": 500, "first_ns": [50] * count,
        "second_ns": [30 if arm == "audit" else 10] * count,
        "pin_ns": [w * 10 for w in widths], "install_ns": [w for w in widths],
        "detach_ns": [w * 2 for w in widths], "reopen_ns": [w * 3 for w in widths],
    }


def trial(count):
    return [row(count, arm) for arm in ("normal", "audit", "audit", "normal") * 5]


class ReopenTests(unittest.TestCase):
    def test_a_fresh_checkout_has_a_parent_for_the_diagnostic_after_the_contract_build(self):
        with tempfile.TemporaryDirectory() as temp:
            base = Path(temp)
            binary = base / "tests" / "target" / "file_io"
            binary.parent.mkdir(parents=True)
            binary.touch()
            artifact = {"reason": "compiler-artifact", "executable": str(binary), "features": [],
                        "target": {"kind": ["bench"], "name": "file_io"}}
            with patch.object(reopen, "ROOT", base), patch.object(reopen.sys, "platform", "darwin"), \
                    patch.object(subprocess, "check_output", return_value=json.dumps(artifact)):
                executable, parent = reopen.prepare()
            self.assertEqual(executable, binary.resolve())
            self.assertTrue(parent.is_dir())

    def test_failure_text_cannot_publish_the_private_path_or_command(self):
        hidden = "private/test/filename"
        for failure in [OSError(1, "detail", hidden), subprocess.CalledProcessError(2, hidden),
                        subprocess.TimeoutExpired([hidden], 120), ValueError(hidden)]:
            with self.subTest(failure=type(failure).__name__):
                self.assertNotIn(hidden, reopen.failure(failure))

    def test_nearest_rank_and_signed_difference_use_the_actual_arm_order(self):
        rows = trial(2000)
        for index, entry in enumerate(rows):
            entry["second_ns"][-100:] = [500] * 100
            if index % 4 == 2:
                entry["second_ns"][0:1900] = [40] * 1900
        result = reopen.summarize(2000, rows)
        self.assertEqual(result["normal"]["second_ns"], {"p50": 10, "p95": 10})
        self.assertEqual(result["audit"]["second_ns"], {"p50": 40, "p95": 40})
        self.assertEqual(result["median_delta_ns"], 25)
        self.assertEqual(result["ratio"]["low"], 3)
        self.assertEqual(result["ratio"]["high"], 4)
        self.assertEqual(result["normal"]["pin_per_file_ns"]["p50"], 10)
        self.assertEqual(result["normal"]["pin_per_file_ns"]["p95"], 10)
        self.assertEqual(result["normal"]["logical_write_bytes"], 2000 * 10 * 32768)

    def test_an_incomplete_reordered_duplicate_or_contradictory_receipt_is_not_a_pair(self):
        rows = trial(256)
        for broken in [rows[:-1], rows + rows[:1], list(reversed(rows[:2])) + rows[2:]]:
            with self.assertRaises(ValueError):
                reopen.summarize(256, broken)
        for key, value in [
            ("files", 257), ("verified", 255), ("block_bytes", 4096), ("batch", 129),
            ("pin_ns", [10]), ("reopen_ns", [10, 20, 30]), ("install_ns", [False, 20]),
            ("second_ns", [0] * 256), ("first_ns", [-1] * 256), ("cpu_100ns", True),
            ("prepare_ns", 0), ("path", "unexpected"),
        ]:
            with self.subTest(field=key), self.assertRaises(ValueError):
                reopen.summarize(256, rows[:-1] + [{**rows[-1], key: value}])
        with self.assertRaises(ValueError):
            reopen.summarize(257, trial(257))

    def test_the_last_short_batch_and_its_verification_are_mandatory(self):
        for key in ["pin_ns", "install_ns", "detach_ns", "reopen_ns"]:
            rows = trial(2000)
            rows[-1][key].pop()
            with self.assertRaises(ValueError):
                reopen.summarize(2000, rows)

    def test_charge_before_start_and_stop_on_the_first_failed_or_cancelled_child(self):
        for failure in (InterruptedError(), KeyboardInterrupt(), ValueError()):
            with tempfile.TemporaryDirectory() as parent:
                folder = Path(parent)
                with patch.object(reopen, "worker", side_effect=[row(256, "normal"), failure]) as run:
                    with self.assertRaises(type(failure)):
                        reopen.measure("binary", folder)
                self.assertEqual(run.call_count, 2)
                records = [json.loads(line) for line in (folder / "arms.jsonl").read_text().splitlines()]
                self.assertEqual(sum(r.get("planned_bytes", 0) for r in records), 2 * 256 * 32768)
                self.assertEqual(records[-1]["arm"], "audit")
                self.assertEqual(list(folder.iterdir()), [folder / "arms.jsonl"])

    def test_a_complete_run_has_a_fixed_budget_and_will_not_overwrite_a_prior_run(self):
        with tempfile.TemporaryDirectory() as parent:
            folder = Path(parent)
            with patch.object(reopen, "worker", side_effect=trial(256) + trial(2000)) as run:
                result = reopen.measure("binary", folder)
                self.assertEqual(run.call_count, 40)
                self.assertEqual(result["logical_write_bytes"], 1410 * 1024 * 1024)
                self.assertEqual(len(result["sha256"]), 64)
                with self.assertRaises(FileExistsError):
                    reopen.measure("binary", folder)
                self.assertEqual(run.call_count, 40)
