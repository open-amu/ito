"""Exercise real pairing and session admission without invoking a device utility."""

from dataclasses import replace
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch

from bench.baseline import budget, groups, programs, report, rounds, series, session

GIB = 1 << 30


class Measurements(unittest.TestCase):
    def test_ceiling_cannot_consume_the_smoke_dataset_or_time_the_cache_fill(self):
        group = groups.GROUPS["seed-4m-4-hot"]
        seed = replace(group, smoke=True, seconds=3)
        paths = []
        def prepare(_, directory, width, length):
            paths.append((directory, width, length))
        with patch("bench.network.throughput.fixtures.prepare_fixture", side_effect=prepare):
            programs.prepare_inputs(Mock(), [seed], Path("fixtures"))
        probe = seed.source_probe()
        self.assertEqual(probe.length, 64 * GIB)
        self.assertEqual((probe.peers, probe.mode, probe.cache), (1, "download", "none"))
        self.assertEqual(paths, [(Path("fixtures"), seed.width, size)
                                 for size in (seed.length, probe.length)])
        download = groups.GROUPS["download-4m-4"].source_probe()
        self.assertEqual((download.peers, download.warmup, download.seconds), (4, 2, 10))

    def test_real_pairing_discards_the_bad_pair_and_removes_every_temporary_output(self):
        calls = []
        def launch(program, group, name, directory, fixtures):
            calls.append((program, name))
            (directory / "payload").write_bytes(b"partial")
            if len(calls) == 2:
                raise rounds.TrialFailure("sampling")
            return {"handles_after": 1}, {"handles_after"}

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            output = root / "evidence"
            output.mkdir()
            with patch.object(session, "launch", side_effect=launch), \
                    patch.object(session.preflight, "inspect", return_value={"valid": True}), \
                    patch.object(session.rusage, "device_written", return_value=100):
                result = session.run(groups.GROUPS["recheck-4m-owner-0"], ["new", "old"],
                                     report.Report(output), root, budget.Budget(0, GIB), 1,
                                     budget.RATE_LIMIT, host=root)
            self.assertEqual(list(root.iterdir()), [output])
            records = [json.loads(row)["recheck-4m-owner-0"]
                       for row in (output / "samples.jsonl").read_text().splitlines()]
            self.assertEqual(result["samples"], 5)
            self.assertEqual([item["round"] for item in records], [1, 2, 3, 4, 5, 1])
            self.assertEqual(records[0]["result"], "sampling")
            self.assertEqual(calls[:2], [("new", "managed"), ("old", "reference")])
            self.assertEqual(calls[2:4], calls[:2][::-1])

    def test_latest_failed_calibration_invalidates_permission_but_keeps_writes(self):
        host = dict(model=1, system=2, build=3, chip=4, ram=5)
        with tempfile.TemporaryDirectory() as tmp:
            parent = Path(tmp) / 'current'
            parent.mkdir()
            for index, status in enumerate(("complete", "cancelled")):
                root = parent / str(index)
                root.mkdir()
                evidence = {"writes": {"actual_bytes": 90}, "builds": [{"tools": {}}],
                            "device": host, "commands": [["./tools/check.sh", "baseline", "calibrate"]]}
                (root / "manifest.json").write_text(json.dumps(evidence))
                groups_ = {"calibration": {"short": True, "peak": 7}} if not index else {}
                (root / "summary.json").write_text(json.dumps({"groups": groups_, "result": status}))
            self.assertEqual(series.previous(parent, host, {}), (180, None, 7))
            with self.assertRaises(ValueError):
                series.previous(parent, dict(host, chip=6), {})

    def test_session_lock_excludes_another_process_handle_and_is_released_on_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            with series.exclusive(root), self.assertRaises(BlockingIOError):
                with series.exclusive(root):
                    self.fail("two sessions admitted")
            with series.exclusive(root):
                self.assertEqual(list(root.iterdir()), [])

    def test_an_older_series_supplies_only_a_conservative_write_forecast(self):
        with tempfile.TemporaryDirectory() as tmp:
            previous = Path(tmp) / "first" / "date"
            previous.mkdir(parents=True)
            details = {"calibration": {"short": True, "peak": 70.01}}
            (previous / "summary.json").write_text(json.dumps({"result": "complete", "groups": details}))
            self.assertEqual(series.previous(Path(tmp) / "next", {}, {}), (0, None, 71))

    def test_readiness_reports_gate_names_without_revealing_local_values_or_purging(self):
        from contextlib import nullcontext
        from bench.baseline.run import readiness
        state = {"valid": False, "backup": False, "power": True, "external_cpu": 123.4}
        with patch.object(series, "awake", return_value=nullcontext(12)), \
                patch.object(session.preflight, "machine", return_value={"purge_authorized": False}), \
                patch.object(session.preflight, "inspect", return_value=state), \
                patch.object(session.cache, "prepare") as cache:
            self.assertEqual(readiness(), ["backup", "cold_cache"])
            state.update(probe_failed=True)
            self.assertIn("probe_failed", readiness())
            cache.assert_not_called()
