"""An isolation round admits only prepared images and rejects noisy attempts as a unit."""

from contextlib import contextmanager
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from bench.baseline import budget, groups, report, rounds, session
from bench.network.isolation import check


class Attempts(unittest.TestCase):
    def test_setup_cannot_start_a_trial_while_the_host_is_busy(self):
        trace = []
        elapsed = [0]

        @contextmanager
        def fixture():
            trace.append("mount")
            try:
                yield self.fail
            finally:
                trace.append("detach")

        def wait(seconds):
            elapsed[0] += seconds

        def inspect(phase):
            trace.append(phase)
            return False

        with self.assertRaisesRegex(rounds.Invalid, "environment"):
            rounds.collect(["A"], self.fail, inspect, self.fail, self.fail, initial=1,
                           prepare=fixture, now=lambda: elapsed[0], delay=wait)
        self.assertEqual(elapsed[0], 600)
        self.assertEqual(trace, ["mount", "setup"] + ["recovery"] * 60 + ["detach"])

    def test_every_replacement_uses_fresh_images_and_still_requires_both_gates(self):
        events = []
        builds = []
        now = [0]
        attempts = [0]

        @contextmanager
        def fixture():
            attempts[0] += 1
            image = attempts[0]
            events.append("mount")
            try:
                yield lambda build: builds.append((image, build)) or 1
            finally:
                events.append("detach")

        def inspect(phase):
            events.append(phase)
            return (attempts[0], phase) not in {(1, "before"), (2, "after")}

        def delay(seconds):
            now[0] += seconds

        rows = []
        result = rounds.collect(["A", "B"], self.fail, inspect, rows.append,
                                lambda valid: {"valid": valid}, prepare=fixture, initial=1,
                                now=lambda: now[0], delay=delay)
        cycle = ["mount", "setup", "before", "after", "detach"]
        self.assertEqual(events, (cycle + ["recovery"] * 3) * 2 + cycle)
        self.assertEqual(builds, [(2, "B"), (2, "A"), (3, "B"), (3, "A")])
        self.assertEqual([r["result"] for r in rows], ["environment", "environment", "valid"])
        self.assertEqual(result["valid"], [{"A": 1, "B": 1}])
        self.assertEqual(now[0], 60)

    def test_real_session_assigns_each_path_its_own_mount_outside_the_workspace(self):
        events, delivered = [], []

        @contextmanager
        def prepare(parent):
            self.assertEqual(parent, host)
            image = object()
            events.append("mount")
            try:
                yield image
            finally:
                events.append("detach")

        def inspect(*_):
            events.append("check")
            return {"valid": True}

        def execute(binary, mode, *, prepared, smoke):
            self.assertFalse(smoke)
            self.assertEqual(mode, "disk")
            self.assertEqual(Path.cwd().parent, host)
            delivered.append(prepared)
            events.append(binary)
            return {"disk_failure_ns": 1000}

        with tempfile.TemporaryDirectory() as tmp:
            host = Path(tmp).resolve()
            out = host / "report"
            out.mkdir()
            builds = [{"probe_throughput": "seed", "network_isolation": name}
                      for name in ("current", "reference")]
            with patch.object(check, "prepared_image", side_effect=prepare), \
                    patch.object(check, "execute", side_effect=execute), \
                    patch.object(session.preflight, "inspect", side_effect=inspect), \
                    patch.object(session.rusage, "device_written", return_value=1), \
                    patch.object(session.assessment, "assess", return_value={"decision": "observed"}):
                session.run(groups.GROUPS["fault-disk"], builds, report.Report(out), host,
                            budget.Budget(0, 1 << 30), 1, budget.RATE_LIMIT, host=host)
            self.assertEqual(list(host.iterdir()), [out])
            self.assertEqual(len(set(delivered)), 10)
            for i in range(5):
                order = ["current", "reference"] if i % 2 == 0 else ["reference", "current"]
                self.assertEqual(events[i*9:i*9+9], ["mount", "mount", "check", "check"] +
                                 order + ["check", "detach", "detach"])
            checks = [json.loads(line)["fault-disk"] for line in (out / "checks.jsonl").read_text().splitlines()]
            self.assertEqual([next(iter(row)) for row in checks], ["setup", "before", "after"] * 5)
