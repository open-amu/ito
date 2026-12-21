"""Protect the executable probe protocol independently of libtorrent and the network."""

import io
import json
import os
import select
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from contextlib import redirect_stdout
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import run


class RunnerTests(unittest.TestCase):
    def invoke(self, scenario: str) -> subprocess.CompletedProcess:
        # Use the production launch path even when source permissions are read-only.
        with tempfile.TemporaryDirectory() as tmp:
            peer = Path(tmp) / "probe peer"
            peer.write_bytes((HERE / "peer.py").read_bytes())
            peer.chmod(0o700)
            return subprocess.run(
                [sys.executable, "-B", str(HERE.parent / "run.py"), peer, peer, "hybrid"],
                env={**os.environ, "ITO_PROBE_TEST_FAULT": scenario}, cwd=tmp,
                capture_output=True, text=True, timeout=20,
            )

    def test_only_restart_reuses_the_checkpoint_after_the_previous_writer_is_reaped(self):
        result = self.invoke("normal")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual([json.loads(line) for line in result.stdout.splitlines()], [
            dict(kind="hybrid", mode=mode, blocks=1, events=["finished"])
            for mode in ("managed", "denied", "default", "dropped", "restart")
        ])

    def test_failures_preserve_exit_codes_and_diagnostics_without_echoing_private_stdout(self):
        for fault, reason in (
            ("port", "invalid seed port"), ("shutdown", "unexpected process exit 17"),
            ("checkpoint", "missing checkpoint barrier"), ("leak", "invalid counter"),
            ("diagnostic", "unexpected process exit 23"),
        ):
            with self.subTest(fault=fault):
                result = self.invoke(fault)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(reason, result.stderr)
                self.assertNotIn("PRIVATE", result.stdout + result.stderr)
                if fault == "diagnostic":
                    self.assertIn("sanitizer diagnostic", result.stderr)

    def test_invalid_fields_never_reach_the_observation_stream(self):
        for fields in (b'"events":["/private/log"]', b'"blocks":true', b'"blocks":-1',
                       b'"mode":"default"', b'"kind":1', b'"key with spaces":1', b'"credentials":2',
                       b'"events":["private"]', b'"events":[]'):
            reply = b'{"mode":"managed",' + fields + b'}'
            with self.subTest(fields=fields), redirect_stdout(io.StringIO()) as output:
                with self.assertRaises(run.ProtocolError):
                    run.record(reply, "managed", "v1")
                self.assertEqual(output.getvalue(), "")

    def test_a_partial_line_times_out_and_the_blocked_child_is_reaped(self):
        # Wait until bytes are available so slow interpreter startup cannot
        # be mistaken for a stall in the middle of a record.
        program = "import sys; print('partial', end='', flush=True); sys.stdin.read()"
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaisesRegex(run.ProtocolError, "timed out"):
                with run.launch(Path(sys.executable), Path(tmp), "-c", program, hold=True) as child:
                    self.assertTrue(select.select([child.stdout], [], [], 10)[0])
                    run.message(child, time.monotonic() + 0.05)
            self.assertEqual(child.returncode, -signal.SIGKILL)

    def test_the_record_limit_includes_the_terminator_and_extra_records_are_rejected(self):
        program = "import sys; print('x' * int(sys.argv[1]))"
        with tempfile.TemporaryDirectory() as tmp:
            def read(code, size):
                with run.launch(Path(sys.executable), Path(tmp), "-c", code, str(size)) as child:
                    deadline = time.monotonic() + 10
                    reply = run.message(child, deadline)
                    run.finish(child, deadline)
                    return len(reply)

            self.assertEqual(read(program, run.MAX_MESSAGE - 1), run.MAX_MESSAGE - 1)
            with self.assertRaisesRegex(run.ProtocolError, "oversized"):
                read(program, run.MAX_MESSAGE)
            with self.assertRaisesRegex(run.ProtocolError, "unexpected extra"):
                read("print('one\\ntwo')", 0)


if __name__ == "__main__":
    unittest.main()
