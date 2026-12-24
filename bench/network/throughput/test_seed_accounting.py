"""Reject inconsistent sender counters before publishing any part of a seed comparison."""

from contextlib import ExitStack, contextmanager, nullcontext
import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import Mock, call, patch

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[2])]
from bench.network.throughput import seeding
from bench.network.throughput.seeding import LENGTH, MIB, ProtocolError


BLOCKS = LENGTH // 16384
PIECES = LENGTH // MIB
PAYLOAD = Path("candidate/sample.bin")
WORK = [7, BLOCKS, 12345, BLOCKS - PIECES, PIECES, LENGTH]


class Accounting(unittest.TestCase):
    def test_only_a_later_wave_may_reuse_up_to_sixteen_pieces_across_all_receivers(self):
        for prior, missing, valid in ((0, 63, False), (0, 64, True), (1, 48, True), (1, 47, False)):
            peer = Mock()
            sender = seeding.Sender(peer, "managed", PAYLOAD, 0, [])
            sender.passes = prior
            peer.expect.return_value = list(map(str, [
                (prior + 8) * LENGTH, 3, missing, 0, 8 * BLOCKS - missing, missing, MIB * missing]))
            with self.subTest(prior=prior, missing=missing):
                if valid:
                    work = sender.report(8)
                    self.assertEqual((work["misses"], work["upload_read_bytes"]), (missing, MIB * missing))
                else:
                    with self.assertRaises(ProtocolError):
                        sender.report(8)
                self.assertEqual(sender.passes, prior)
                peer.expect.assert_called_once_with("pass", 7)

    def test_previews_cost_host_reads_and_jobs_but_cannot_replace_a_peer_block(self):
        peer = Mock()
        sender = seeding.Sender(peer, "managed", PAYLOAD, 0, [])
        row = [LENGTH, 7, PIECES, 123, BLOCKS - 1, 1, LENGTH]
        peer.expect.return_value = row
        work = sender.report()
        self.assertEqual((work["hits"], work["misses"]), (BLOCKS - 1, 1))
        self.assertEqual((work["upload_fills"], work["preload_reads"]), (PIECES, PIECES - 1))
        for index, value in ((2, PIECES - 1), (4, BLOCKS), (5, 2),
                             (6, LENGTH - MIB), (6, LENGTH - 1), (6, LENGTH + MIB)):
            peer.expect.return_value = row.copy()
            peer.expect.return_value[index] = value
            with self.subTest(index=index, value=value), self.assertRaises(ProtocolError):
                sender.report()

    def test_eight_bare_receivers_must_all_appear_in_the_cumulative_counter(self):
        peer = Mock()
        sender = seeding.Sender(peer, "bare", PAYLOAD, 0, [])
        sender.passes = 1
        peer.expect.side_effect = [[str(8 * LENGTH)], [str(9 * LENGTH)]]
        with self.assertRaises(ProtocolError):
            sender.report(8)
        self.assertEqual(sender.report(8), {})
        self.assertEqual(sender.passes, 1)
        self.assertEqual(peer.send.call_args_list, [call("sent"), call("sent")])

    def test_unsupported_receiver_counts_do_not_consume_a_sender_report(self):
        for mode in ("bare", "managed"):
            peer = Mock()
            sender = seeding.Sender(peer, mode, PAYLOAD, 0, [])
            for copies in (0, 3, 16):
                with self.subTest(mode=mode, copies=copies), self.assertRaises(ProtocolError):
                    sender.report(copies)
            self.assertEqual(sender.passes, 0)
            peer.send.assert_not_called()
            peer.expect.assert_not_called()

    def test_both_counters_accumulate_payload_but_work_counts_only_the_last_pass(self):
        for mode in ("managed", "bare"):
            peer = Mock()
            sender = seeding.Sender(peer, mode, PAYLOAD, 0, [])
            sender.passes = 1
            managed = mode == "managed"
            report = [2 * LENGTH, *(WORK if managed else [])]
            peer.expect.return_value = list(map(str, report))
            work = dict(turns=7, jobs=BLOCKS, queue_ns=12345, hits=BLOCKS - PIECES,
                        misses=PIECES, upload_read_bytes=LENGTH, upload_fills=PIECES, preload_reads=0)
            self.assertEqual(sender.report(), work if managed else {})
            if managed:
                peer.send.assert_not_called()
                peer.expect.assert_called_once_with("pass", 7)
            else:
                peer.send.assert_called_once_with("sent")
                peer.expect.assert_called_once_with("sent", 1)
            invalid = [(0, LENGTH), (0, 2 * LENGTH + 1)]
            if managed:
                peer.expect.return_value[2] = str(PIECES)
                self.assertEqual(sender.report(), dict(work, jobs=PIECES))
                peer.expect.return_value = list(map(str, [2 * LENGTH, 7, 0, 0, BLOCKS, 0, 0]))
                with self.assertRaises(ProtocolError):
                    sender.report()
                invalid.extend([(1, 0), (2, PIECES - 1), (4, BLOCKS), (5, PIECES - 1), (6, LENGTH - 1)])
            for index, value in invalid:
                peer.expect.return_value = list(map(str, report))
                peer.expect.return_value[index] = str(value)
                with self.subTest(mode=mode, index=index, value=value), self.assertRaises(ProtocolError):
                    sender.report()
                self.assertEqual(sender.passes, 1)


class Publication(unittest.TestCase):
    def setUp(self):
        stack = ExitStack()
        self.addCleanup(stack.close)
        stack.enter_context(patch.object(sys, "platform", "darwin"))
        stack.enter_context(patch.object(seeding.tempfile, "TemporaryDirectory",
                                         return_value=nullcontext("work")))
        self.output = stack.enter_context(patch.object(seeding, "print", create=True))
        self.launch = stack.enter_context(patch.object(seeding, "Peer"))

    @contextmanager
    def candidate(self, root, name):
        self.assertEqual(root, Path("work") / name)
        peer = Mock()
        peer.sample.side_effect = lambda condition: dict(mode=name, condition=condition)
        yield peer
        self.output.assert_not_called()

    def test_paired_runs_reuse_one_sender_each_and_publish_only_after_both_finish(self):
        with patch.object(seeding, "sender", side_effect=self.candidate) as sender:
            seeding.run("paired")
        self.assertEqual(sender.call_count, 2)
        rows = [json.loads(entry.args[0]) for entry in self.output.call_args_list]
        self.assertEqual([(row["trial"], row["mode"], row["condition"]) for row in rows], [
            (1, "bare", "hot"), (1, "managed", "hot"),
            (2, "managed", "cold"), (2, "bare", "cold"),
            (3, "bare", "cold"), (3, "managed", "cold"),
            (4, "managed", "hot"), (4, "bare", "hot"),
            (5, "bare", "hot"), (5, "managed", "hot")])

    def test_another_sender_or_cache_condition_invalidates_the_whole_run(self):
        for mode, condition in (("managed", "cold"), ("bare", "hot")):
            with self.subTest(mode=mode, condition=condition), patch.object(seeding, "sender") as sender:
                peer = sender.return_value.__enter__.return_value
                peer.sample.side_effect = [dict(mode="bare", condition="hot"),
                                           dict(mode=mode, condition=condition)]
                with self.assertRaises(ProtocolError):
                    seeding.run("bare")
                self.assertEqual(peer.sample.call_args_list, [call("hot"), call("cold")])
                self.output.assert_not_called()

    def test_process_failures_do_not_disclose_paths_or_command_lines(self):
        failures = [FileNotFoundError(2, "missing", "/private/fixture"),
                    subprocess.TimeoutExpired(["/private/probe", "magnet"], 15)]
        for error in failures:
            with patch.object(seeding, "run", side_effect=error), self.assertRaises(SystemExit) as exit:
                seeding.main("managed")
            self.assertEqual(exit.exception.code, "FAIL: seeding process or measurement failed")
            self.output.assert_not_called()

    def test_unsupported_modes_and_platforms_never_start_a_peer(self):
        for platform, mode in (("linux", "paired"), ("darwin", "both")):
            with patch.object(sys, "platform", platform), self.assertRaises(ValueError):
                seeding.run(mode)
        self.launch.assert_not_called()
        self.output.assert_not_called()


if __name__ == "__main__":
    unittest.main()
