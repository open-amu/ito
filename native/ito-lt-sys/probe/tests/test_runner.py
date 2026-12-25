"""Protect the executable probe protocol independently of libtorrent and the network."""

import io
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import run
from supervisor import KILLED, ready


class RunnerTests(unittest.TestCase):
    def install_peer(self) -> Path:
        if os.name == "nt":
            return HERE / "peer.py"
        # CTest runs from the executable build tree. The fixture data in
        # TMPDIR may be on a deliberately noexec test mount.
        binaries = tempfile.TemporaryDirectory(dir=Path.cwd())
        self.addCleanup(binaries.cleanup)
        peer = Path(binaries.name) / "probe peer"
        peer.write_bytes((HERE / "peer.py").read_bytes())
        peer.chmod(0o700)
        return peer

    def invoke(self, scenario: str, kind: str = "hybrid") -> subprocess.CompletedProcess:
        with tempfile.TemporaryDirectory() as tmp:
            peer = self.install_peer()
            return subprocess.run(
                [sys.executable, "-B", str(HERE.parent / "run.py"), peer, peer, kind],
                env={**os.environ, "ITO_PROBE_TEST_FAULT": scenario}, cwd=tmp,
                capture_output=True, text=True, timeout=20,
            )

    def test_only_restart_reuses_the_checkpoint_after_the_previous_writer_is_reaped(self):
        for kind in ("v1", "v2", "hybrid"):
            with self.subTest(kind=kind):
                result = self.invoke("normal", kind)
                self.assertEqual(result.returncode, 0, result.stderr)
                expected = [
                    dict(kind=kind, mode=mode, blocks=1, events=["finished"])
                    for mode in ("managed", "denied", "default", "dropped", "restart")
                ]
                for mode in ("managed_restart", "managed_corrupt", "managed_boundary"):
                    if mode == "managed_boundary" and kind != "v1":
                        continue
                    expected.append(dict(kind=kind, mode=mode, blocks=1, selected_bytes=12,
                                         claimed_pieces=3, closed=1, detached=1,
                                         restored_pieces=3 if mode == "managed_restart" else 2,
                                         events=["rechecked", "read_verified"]))
                self.assertEqual([json.loads(line) for line in result.stdout.splitlines()], expected)

    def test_the_supervisor_pins_open_objects_before_the_writer_saves_and_exits(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            work = root / "managed_restart"
            torrent = root / "seed.torrent"
            torrent.write_bytes(b"fixture")
            peer = self.install_peer()
            killed = []
            stop = subprocess.Popen.kill
            pin = run.pin

            def inspect_pin(directory):
                for name in ("payload.bin", "boundary.bin"):
                    self.assertEqual((directory / "output" / name).stat().st_size, 0)
                return pin(directory)

            def inspect(writer):
                try:
                    self.assertIsNone(writer.poll())
                    self.assertEqual(writer.pid, int((work / "resume").read_text()))
                    self.assertEqual(len((work / "identities.txt").read_text().splitlines()), 3)
                    self.assertEqual((work / "output" / "payload.bin").read_bytes(), b"abc")
                    killed.append(writer)
                finally:
                    stop(writer)

            with patch.object(subprocess.Popen, "kill", inspect), patch.object(run, "pin", inspect_pin):
                with patch.dict(os.environ, ITO_PROBE_TEST_FAULT="normal"):
                    with redirect_stdout(io.StringIO()):
                        run.run_client(peer, work, "managed_restart", torrent, "16161", "v2")
            self.assertEqual([p.returncode for p in killed], [KILLED])

    def test_a_prior_trial_cannot_redirect_a_recovery_directory(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            working = root / "managed_restart"
            if os.name == "nt":
                (root / "prior").mkdir()
                subprocess.run(["cmd.exe", "/d", "/c", "mklink", "/j", "managed_restart", "prior"],
                               cwd=root, check=True, capture_output=True)
            else:
                working.symlink_to(root, target_is_directory=True)
            with self.assertRaises(FileExistsError):
                run.run_client(root / "unused", working, "managed_restart", root, "16161", "v1")
            self.assertFalse((root / "output").exists())
            self.assertFalse((working / "output").exists())

    def test_recovery_requires_recheck_reuse_and_termination_evidence(self):
        valid = dict(mode="managed_restart", events=["rechecked", "read_verified"],
                     claimed_pieces=3, restored_pieces=3, selected_bytes=12, closed=1, detached=1)
        for invalid in (
            dict(events=["read_verified", "rechecked"]), dict(events=["read_verified"]),
            dict(selected_bytes=0), dict(claimed_pieces=2), dict(restored_pieces=0),
            dict(detached=0), dict(closed=0),
        ):
            with self.subTest(invalid=invalid), redirect_stdout(io.StringIO()) as output:
                reply = json.dumps({**valid, **invalid}).encode()
                with self.assertRaisesRegex(run.ProtocolError, "invalid recovery evidence"):
                    run.record(reply, "managed_restart", "hybrid")
                self.assertEqual(output.getvalue(), "")

    def test_failures_preserve_exit_codes_and_diagnostics_without_echoing_private_stdout(self):
        for fault, reason in (
            ("port", "invalid seed port"), ("shutdown", "unexpected process exit 17"),
            ("checkpoint", "missing checkpoint barrier"), ("leak", "invalid counter"),
            ("skip_pin", "missing pin barrier"), ("repeat_pin", "missing checkpoint barrier"),
            ("diagnostic", "unexpected process exit 23"),
            ("stale", "invalid recovery evidence"),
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
                with run.launch(Path(run.PYTHON), Path(tmp), "-c", program, hold=True) as child:
                    self.assertTrue(ready(child.stdout, time.monotonic() + 10))
                    run.message(child, time.monotonic() + 0.05)
            self.assertEqual(child.returncode, KILLED)

    def test_the_record_limit_includes_the_terminator_and_extra_records_are_rejected(self):
        program = "import sys; print('x' * int(sys.argv[1]))"
        with tempfile.TemporaryDirectory() as tmp:
            def read(code, size):
                with run.launch(Path(run.PYTHON), Path(tmp), "-c", code, str(size)) as child:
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
