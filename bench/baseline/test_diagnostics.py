"""One short attempt per workload. Reuse the build and keep every failed row."""

from contextlib import ExitStack, nullcontext
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from bench.baseline import coordinator, report, rounds, session
from bench.baseline.run import parser


class Diagnostics(unittest.TestCase):
    def test_a_failed_diagnostic_preserves_the_partial_pair_without_waiting(self):
        calls, rows = [], []

        def attempt(path):
            calls.append(path)
            if len(calls) == 2:
                raise rounds.TrialFailure("sampling")
            return 1

        with self.assertRaises(rounds.DiagnosticFailure):
            rounds.collect(["a", "b"], attempt, lambda _: True, rows.append, self.fail,
                           diagnostic=True, initial=1, delay=self.fail)
        self.assertEqual(calls, ["b", "a"])
        self.assertEqual(rows, [dict(round=1, sequence=1, observations={"b": 1}, result="sampling")])

    def test_a_diagnostic_cannot_be_extended_into_a_comparison(self):
        for initial in (1, 5):
            launches = []
            with self.assertRaises(ValueError):
                rounds.collect(["a"], launches.append, lambda _: True, lambda _: None,
                               lambda _: {"extend": True}, initial=initial, diagnostic=True)
            self.assertEqual(len(launches), int(initial == 1))

    def test_one_build_serves_independent_diagnostics_and_rechecks_after_setup(self):
        args = parser().parse_args(["session", "--smoke", "--allow-purge", "--series", "short",
                                    "--group", "seed-1m-1-cold", "--group", "load-1m-download-pump"])
        steps = []

        def launch(program, group, path, directory, fixtures):
            steps.append((group.name, path))
            if path == "ceiling":
                raise rounds.TrialFailure("integrity")
            return {"valid": True}, {"valid"}

        def admit(*_):
            steps.append("admit")

        with tempfile.TemporaryDirectory() as tmp, ExitStack() as stack:
            root = Path(tmp)
            def override(module, name, **kwargs):
                return stack.enter_context(patch.object(module, name, **kwargs))

            override(coordinator, "revisions", return_value=["a" * 40])
            override(coordinator.manifest, "toolchain")
            override(coordinator.preflight, "VOLUME", new=root)
            machine = override(coordinator.preflight, "machine", return_value={})
            override(coordinator.preflight, "admit", side_effect=admit)
            override(coordinator.preflight, "inspect", return_value={"valid": True})
            override(coordinator.series, "previous", return_value=(0, None, 0))
            override(coordinator.series, "awake", side_effect=lambda: nullcontext(1))
            override(coordinator.series, "watch_writes", return_value=nullcontext())
            override(coordinator.rusage, "device_written", return_value=1)
            override(coordinator.shutil, "disk_usage").return_value.free = 200 << 30
            build = override(coordinator.programs, "builds", return_value=nullcontext(([{}], [object()])))
            override(coordinator.programs, "prepare_inputs", side_effect=lambda *_: steps.append("built"))
            override(session, "launch", side_effect=launch)
            override(session.participants, "workspace", side_effect=lambda _: nullcontext(root))
            override(report, "validate")
            result = coordinator.execute(root, args)
            path, = root.glob("target/baseline/macos/short/*/samples.jsonl")
            rows = [json.loads(line) for line in path.read_text().splitlines()]
        machine.assert_called_once_with(diagnostic=False)
        build.assert_called_once()
        self.assertEqual(steps, ["built", "admit", ("seed-1m-1-cold", "ceiling"),
                                 ("load-1m-download-pump", "managed")])
        self.assertEqual(len(rows), 2)
        self.assertEqual(rows[0]["seed-1m-1-cold"]["result"], "integrity")
        self.assertEqual(result["result"], "diagnostic")
        self.assertEqual(result["groups"]["seed-1m-1-cold"], {"decision": "unavailable", "samples": 0})
        self.assertEqual(result["groups"]["load-1m-download-pump"]["decision"], "diagnostic")
