"""The sampler must reject partial evidence even when the benchmark exits cleanly."""

import io
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import check
import resources
from resources import Resources


class SavedDownload(unittest.TestCase):
    def check_saved_file(self, data, verify):
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            root = work / "downloads"
            group = root / ".ito" / ("1" * 32)
            group.mkdir(parents=True)
            (root / ".ito-owner").touch()
            internal = group / ("payload-" + "2" * 32)
            internal.write_bytes(data)
            with self.assertRaises(check.ProtocolError, msg="hidden payload without user file"):
                verify(work)
            visible = root / "x"
            internal.rename(visible)
            verify(work)
            for misplaced in [root / "x(1)", group / "x", work / "x"]:
                visible.rename(misplaced)
                with self.subTest(path=misplaced.name), self.assertRaises(check.ProtocolError):
                    verify(work)
                misplaced.rename(visible)
            internal.write_bytes(data)
            with self.assertRaises(check.ProtocolError, msg="duplicate full payload"):
                verify(work)

    def test_a_hidden_copy_cannot_supply_a_managed_download_observation(self):
        import workload
        self.check_saved_file(b"\x01" * workload.PIECE, lambda work: workload.verify(work, 1))

    def test_a_hidden_copy_cannot_supply_a_verified_playback_observation(self):
        import paced
        with patch.object(paced, "LENGTH", 2 * paced.BLOCK):
            data = bytes(paced.BLOCK) + b"\x01\x00\x00\x00" * (paced.BLOCK // 4)
            self.check_saved_file(data, paced.verify)

    def test_the_manual_download_still_checks_the_private_group_payload(self):
        import workload
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            group = work / "downloads" / ("1" * 32)
            group.mkdir(parents=True)
            payload = group / ("payload-" + "2" * 32)
            payload.write_bytes(b"\x01" * workload.PIECE)
            workload.verify(work, 1, managed=False)
            payload.write_bytes(b"\x02" * workload.PIECE)
            with self.assertRaises(check.ProtocolError):
                workload.verify(work, 1, managed=False)


class ProcessCounters(unittest.TestCase):
    def test_darwin_ignores_headers_regular_files_and_pipes(self):
        output = [
            b"USER  PID  TT    COMMAND\nuser 47 tty   probe  47\n     47              47\n",
            b"   14816\n",
            b"p47\nfcwd\ntDIR\nf0\ntPIPE\nf1\ntREG\nf2\ntIPv4\nf3\ntIPv6\n",
        ]
        with patch("subprocess.check_output", side_effect=output):
            self.assertEqual(resources._darwin(47), Resources(2, 14816, 2))

    def test_darwin_refuses_a_descriptor_list_for_another_process(self):
        output = [b"47\n", b"1000\n", b"p48\nf0\ntIPv4\n"]
        with patch("subprocess.check_output", side_effect=output), self.assertRaises(ValueError):
            resources._darwin(47)

    def test_linux_counts_only_socket_descriptors_and_resident_pages(self):
        with tempfile.TemporaryDirectory() as work, patch.object(resources, "Path", return_value=Path(work)):
            proc = Path(work) / "47"
            (proc / "task" / "1").mkdir(parents=True)
            (proc / "task" / "2").mkdir()
            (proc / "fd").mkdir()
            for index, label in enumerate(("pipe:[12]", "socket:[23]", "anon_inode:[eventfd]")):
                (proc / "fd" / str(index)).symlink_to(label)
            rollup = proc / "smaps_rollup"
            rollup.write_text("Rss: 1000 kB\nPss: 600 kB\n", encoding="ascii")
            self.assertEqual(resources._linux(47), Resources(2, 1000, 1))
            rollup.write_text("Rss: 1000 MB\n", encoding="ascii")
            with self.assertRaises(ValueError):
                resources._linux(47)


class Evidence(unittest.TestCase):
    def test_only_an_exact_hash_and_local_port_can_reach_the_driver(self):
        topic = b"magnet:?xt=urn:btih:" + b"a" * 40
        with patch.object(check, "receive", side_effect=[b"65535\n", topic, b"\n"]):
            self.assertEqual(check.seed_identity(None), b"65535\n" + topic + b"\n")
        for data in (b"0\n" + topic + b"\n", b"65536\n" + topic + b"\n",
                     b"80\n" + topic + b"&tr=a\n", b"x" * 97, b""):
            with self.subTest(length=len(data)), patch.object(check, "receive", return_value=data):
                with self.assertRaises(check.ProtocolError):
                    check.seed_identity(None)

    def test_a_failed_observer_reaps_the_worker_and_keeps_its_files_disposable(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "client"
            with self.assertRaises(check.ProtocolError):
                with check.measured(Path(sys.executable), root) as child:
                    check.send(child, b"pass\n")
                    raise check.ProtocolError("discard")
            self.assertIsNotNone(child.returncode)
        self.assertFalse(root.exists())

    @staticmethod
    def observe(**changes):
        base = Resources(2, 10, 0)
        reserved = Resources(26, 22, 0)
        live = Resources(26, 25, 8)
        stages = dict(baseline=base, reserved=reserved, rejected=reserved,
                      connected=live, active=live, reused=live, released=Resources(2, 24, 0))
        stages.update(changes)
        messages = [(stage + " 1").encode() for stage in stages]
        worker = SimpleNamespace(pid=47, stdin=io.BytesIO())
        with patch.object(check, "message", side_effect=messages), patch.object(check, "finish"), \
                patch.object(check, "sample", side_effect=list(stages.values())):
            result = check.observe(worker, "direct", 8)
        return result, worker.stdin.getvalue()

    def test_release_does_not_require_allocator_rss_to_return_to_baseline(self):
        samples, replies = self.observe()
        self.assertEqual(replies, b"next\n" * 7)
        self.assertEqual(samples["released"]["rss_kib"], 24)

    def test_refuses_missing_connections_residual_resources_and_failed_reuse(self):
        for stage, sample in (
            ("reserved", Resources(26, 22, 1)), ("active", Resources(26, 25, 7)),
            ("active", Resources(2, 25, 8)), ("reused", Resources(29, 25, 9)),
            ("released", Resources(2, 25, 1)), ("released", Resources(3, 25, 0)),
        ):
            with self.subTest(stage=stage, sample=sample), self.assertRaises(check.ProtocolError):
                self.observe(**{stage: sample})

    def test_an_out_of_order_stage_never_receives_a_continue_signal(self):
        worker = SimpleNamespace(pid=47, stdin=io.BytesIO())
        with patch.object(check, "message", return_value=b"active 1"), \
                self.assertRaises(check.ProtocolError):
            check.observe(worker, "direct", 1)
        self.assertFalse(worker.stdin.getvalue())
