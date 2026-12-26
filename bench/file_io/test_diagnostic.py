"""Windows file timings must stay complete, bounded and outside judged sessions."""

import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

from bench.file_io import diagnostic


def samples(arm):
    return {"arm": arm, "block_bytes": 16384, "append_ns": list(range(1, 1025)),
            "read_ns": list(range(1024, 0, -1)), "close_ns": 50000,
            "cpu_100ns": 625000, "process_write_bytes": (16 << 20) + 16}


class DiagnosticTests(unittest.TestCase):
    def test_unfinished_or_failed_children_release_the_handle_without_counts(self):
        for status in (None, 1):
            close = Mock(return_value=True)
            with (self.subTest(status=status),
                  patch.object(diagnostic.counters, "api", side_effect=[Mock(return_value=42), close]),
                  patch.object(diagnostic.counters, "counters") as read):
                with self.assertRaisesRegex(ValueError, "did not finish"):
                    with diagnostic.counters.observe(Mock(pid=7, returncode=status)) as usage:
                        self.assertEqual(usage, {})
                close.assert_called_once_with(42)
                read.assert_not_called()

    def test_counter_failure_releases_the_handle_without_partial_results(self):
        close = Mock(return_value=True)
        with (patch.object(diagnostic.counters, "api", side_effect=[Mock(return_value=42), close]),
              patch.object(diagnostic.counters, "counters", side_effect=OSError("query failed"))):
            with self.assertRaisesRegex(OSError, "query failed"):
                with diagnostic.counters.observe(Mock(pid=7, returncode=0)) as usage:
                    pass
            self.assertEqual(usage, {})
            close.assert_called_once_with(42)

    def test_timeout_releases_the_query_handle_and_reaps_the_blocked_child(self):
        query = Mock(return_value=42)
        close = Mock(return_value=True)
        with patch.object(diagnostic.counters, "api", side_effect=[query, close]), \
                patch.object(subprocess, "Popen") as spawn:
            child = spawn.return_value.__enter__.return_value
            child.poll.return_value = None
            child.communicate.side_effect = [subprocess.TimeoutExpired("worker", 120), (b"", None)]
            with self.assertRaises(subprocess.TimeoutExpired):
                diagnostic.counters.run("worker", "scratch", "managed")
            query.assert_called_once_with(0x1000, False, child.pid)
            close.assert_called_once_with(42)
            child.kill.assert_called_once_with()
            child.communicate.assert_called_with()

    def test_interleaved_arms_keep_logical_writes_separate_from_process_counters(self):
        with tempfile.TemporaryDirectory() as folder, patch.object(diagnostic.counters, "run") as run:
            run.side_effect = lambda _binary, _directory, arm: samples(arm)
            result = diagnostic.measure("benchmark", Path(folder))
            arms = [call.args[2] for call in run.call_args_list]
            self.assertEqual(arms, ["plain", "managed", "managed", "plain"] * 2)
            self.assertTrue(result["diagnostic_only"])
            self.assertNotIn("decision", result)
            raw = Path(folder) / "arms.jsonl"
            self.assertEqual(list(Path(folder).iterdir()), [raw])
            self.assertEqual(result["sha256"], hashlib.sha256(raw.read_bytes()).hexdigest())
            self.assertEqual(diagnostic.BUDGET, 128 << 20)
            for arm in result["arms"].values():
                self.assertEqual(arm["logical_write_bytes"], 64 << 20)
                self.assertEqual(arm["process_write_bytes"], (64 << 20) + 64)
                self.assertEqual(arm["cpu_seconds_per_gib_written"], 4.0)
                self.assertEqual(arm["append_ns"]["p50"], 512)
                self.assertEqual(arm["read_ns"]["p95"], 973)
                self.assertEqual(arm["close_ns"], [50000] * 4)

    def test_failed_arm_keeps_its_budget_and_stops_without_retry_or_summary(self):
        with tempfile.TemporaryDirectory() as folder, patch.object(diagnostic.counters, "run") as run:
            run.side_effect = [samples("plain"), subprocess.TimeoutExpired("child", 120)]
            with self.assertRaises(subprocess.TimeoutExpired):
                diagnostic.measure("benchmark", Path(folder))
            self.assertEqual(run.call_count, 2)
            raw = Path(folder) / "arms.jsonl"
            rows = [json.loads(line) for line in raw.read_bytes().splitlines()]
            self.assertEqual(len(rows), 3)
            self.assertEqual(rows[-1], {"slot": 1, "arm": "managed", "planned_bytes": 16 << 20})
            self.assertEqual(list(Path(folder).iterdir()), [raw])

    def test_wrong_order_volume_or_invalid_samples_cannot_be_summarized(self):
        valid = [samples(arm) for arm in diagnostic.ORDER]
        for trial in (valid[:-1], valid + valid[:1], valid[1:] + valid[:1]):
            with self.assertRaises(ValueError):
                diagnostic.summarize(trial)
        for key, value in (("arm", "other"), ("block_bytes", 4096), ("read_ns", [1] * 1023),
                           ("append_ns", [1] * 1025), ("append_ns", [float("nan")] * 1024),
                           ("cpu_100ns", -1), ("process_write_bytes", True), ("close_ns", -1)):
            with self.subTest(field=key), self.assertRaises(ValueError):
                diagnostic.summarize([{**valid[0], key: value}, *valid[1:]])

    def test_only_one_current_non_native_file_benchmark_can_run(self):
        with tempfile.TemporaryDirectory() as folder:
            binary = Path(folder) / "file_io.exe"
            binary.touch()
            product = {"reason": "compiler-artifact", "features": [], "executable": str(binary),
                       "target": {"kind": ["bench"], "name": "file_io"}}
            self.assertEqual(diagnostic.benchmark([product]), binary.resolve())
            for products in ([], [product, product], [dict(product, features=["native"])],
                             [dict(product, target={"kind": ["test"], "name": "file_io"})]):
                with self.assertRaises(ValueError):
                    diagnostic.benchmark(products)
            binary.unlink()
            with self.assertRaises(FileNotFoundError):
                diagnostic.benchmark([product])

    def test_ci_elevation_and_other_hosts_are_rejected_before_any_build(self):
        for platform, ci, elevated in (("win32", "true", False), ("win32", "", True), ("linux", "", False)):
            with self.subTest(platform=platform, ci=ci, elevated=elevated), \
                    patch.object(sys, "argv", ["diagnostic"]), patch.object(sys, "platform", platform), \
                    patch.dict(diagnostic.os.environ, CI=ci), \
                    patch.object(diagnostic, "api", return_value=lambda: elevated), \
                    patch.object(subprocess, "check_output") as command:
                with self.assertRaisesRegex(ValueError, "non-elevated"):
                    diagnostic.main()
                command.assert_not_called()


if __name__ == "__main__":
    unittest.main()
