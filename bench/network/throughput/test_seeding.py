"""Only complete, separately verified hot and cold uploads may be reported."""

from contextlib import ExitStack, contextmanager, nullcontext
import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import ANY, Mock, call, patch

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[2])]
from bench.network.throughput import seeding
from bench.network.throughput.seeding import LENGTH, MIB, ProtocolError


BLOCKS = LENGTH // 16384
PIECES = LENGTH // MIB
PAYLOAD = Path("candidate/sample.bin")
# The first block opens the clock. Every subsequent block takes 100 ns.
WINDOWS = [51100] + [51200] * 7
ARRIVAL = [BLOCKS, sum(WINDOWS), PIECES - 1, 6300, 100, 100, 100, *WINDOWS]
WORK = [7, BLOCKS, 12345, BLOCKS - PIECES, PIECES, LENGTH]


class Accounting(unittest.TestCase):
    def test_both_counters_accumulate_payload_but_work_counts_only_the_last_pass(self):
        for mode in ("managed", "bare"):
            peer = Mock()
            sender = seeding.Sender(peer, mode, PAYLOAD, 0, [])
            sender.passes = 1
            managed = mode == "managed"
            report = [2 * LENGTH, *(WORK if managed else [])]
            peer.expect.return_value = list(map(str, report))
            work = dict(turns=7, jobs=BLOCKS, queue_ns=12345, hits=BLOCKS - PIECES,
                        misses=PIECES, upload_read_bytes=LENGTH)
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

    def test_arrivals_require_complete_windows_and_consistent_piece_and_gap_counts(self):
        self.assertEqual(seeding.arrivals(map(str, ARRIVAL)), dict(
            windows_ns=WINDOWS, arrival_ns=sum(WINDOWS), changes=PIECES - 1,
            between_ns=6300, gap_p50_ns=100, gap_p95_ns=100, gap_max_ns=100))
        invalid = [ARRIVAL[:-1], [*ARRIVAL, 0], [BLOCKS, 0, PIECES - 1] + [0] * 12]
        for index, value in ((0, BLOCKS - 1), (2, PIECES - 2), (2, BLOCKS),
                             (3, sum(WINDOWS) + 1), (4, 101), (5, 101),
                             (6, sum(WINDOWS) + 1), (7, 51101)):
            row = ARRIVAL.copy()
            row[index] = value
            invalid.append(row)
        for row in invalid:
            with self.subTest(row=row), self.assertRaises(ProtocolError):
                seeding.arrivals(map(str, row))


class Exchange(unittest.TestCase):
    def setUp(self):
        def replace(owner, name, *args, **kwargs):
            handle = patch.object(owner, name, *args, **kwargs)
            self.addCleanup(handle.stop)
            return handle.start()

        replace(sys, "platform", "darwin")
        replace(seeding.tempfile, "TemporaryDirectory").return_value.__enter__.return_value = "work"
        replace(seeding.time, "monotonic_ns", return_value=100)
        self.output = replace(seeding, "print", create=True)
        self.launch = replace(seeding, "Peer")
        self.events = Mock()
        self.launch.return_value.__enter__.return_value = self.events.sink
        replace(seeding, "residency", self.events.cache)
        self.events.cache.prepare.return_value = dict(total_pages=4096)
        self.events.cache.confirm.return_value = 0
        replace(seeding.rusage, "sample", self.events.usage)
        self.events.usage.side_effect = [
            Mock(cpu_ns=1000, read_bytes=10), Mock(cpu_ns=2000, read_bytes=LENGTH + 10)]
        self.events.peer.child.pid = 42
        self.events.peer.expect.return_value = list(map(str, [LENGTH, *WORK]))
        self.sender = seeding.Sender(self.events.peer, "managed", PAYLOAD, 30, ["probe", "memory"])

    def receiver(self, size=LENGTH, elapsed=409):
        self.events.sink.expect.side_effect = [
            ["4321"], [str(size), str(elapsed), "20", "80"], list(map(str, ARRIVAL))]

    def test_only_the_transfer_is_metered_and_the_memory_sink_verifies_afterwards(self):
        self.receiver()
        with ExitStack() as stack:
            stack.enter_context(patch("builtins.open", side_effect=AssertionError))
            stack.enter_context(patch.object(Path, "open", side_effect=AssertionError))
            stack.enter_context(patch.object(seeding.os, "open", side_effect=AssertionError))
            row = self.sender.sample("cold")
        self.launch.assert_called_once_with(Path("work/sink"), "probe", "memory")
        self.assertEqual(self.events.mock_calls, [
            call.cache.prepare(PAYLOAD, "cold"), call.sink.expect("ready", 1),
            call.cache.confirm(PAYLOAD, "cold", ANY), call.usage(42), call.peer.send("serve"),
            call.sink.send("go"), call.sink.expect("received", 4), call.usage(42),
            call.sink.send("verify"), call.sink.expect("arrival", 15), call.sink.finish(),
            call.peer.expect("pass", 7)])
        self.assertEqual(self.sender.passes, 1)
        self.assertEqual(row["cache"], dict(total_pages=4096, confirmed_pages=0))
        self.assertEqual((row["mode"], row["condition"], row["diagnostic_only"]), ("managed", "cold", True))
        self.assertEqual((row["cpu_ns"], row["disk_read"], row["age_ns"]), (1000, LENGTH, 70))
        self.assertEqual((row["seed_us"], row["arrival_ns"]), (409, 409500))
        self.output.assert_not_called()

    def test_cache_claims_must_agree_with_the_senders_disk_reads(self):
        for mode, read in [("hot", LENGTH), ("cold", 0), ("hot", -1)]:
            self.receiver()
            self.events.usage.side_effect = [Mock(cpu_ns=1, read_bytes=1),
                                             Mock(cpu_ns=2, read_bytes=1 + read)]
            with self.subTest(mode=mode, read=read), self.assertRaises(ProtocolError):
                self.sender.sample(mode)
            self.assertEqual(self.sender.passes, 0)
            self.output.assert_not_called()

    def test_wrong_payload_count_stops_before_verification_or_sender_accounting(self):
        self.receiver(size=LENGTH - 1)
        with self.assertRaises(ProtocolError):
            self.sender.sample("cold")
        self.events.sink.send.assert_called_once_with("go")
        self.events.peer.expect.assert_not_called()
        self.assertEqual(self.sender.passes, 0)

    def test_arrival_span_cannot_exceed_the_truncated_transfer_time_by_one_microsecond(self):
        self.receiver(elapsed=408)
        with self.assertRaises(ProtocolError):
            self.sender.sample("cold")
        self.events.sink.send.assert_called_with("verify")
        self.assertEqual(self.sender.passes, 0)

    def test_memory_receivers_share_one_seed_and_the_final_counter_precedes_the_digest(self):
        env = dict(ITO_LT_SEED="probe", ITO_LT_BENCH="managed")
        digest = hashlib.sha256(b"seed").hexdigest()
        for sent, data in ((2 * LENGTH, b"seed"), (LENGTH, b"seed"), (2 * LENGTH, b"changed")):
            source, candidate, payload = Mock(), Mock(), Mock()
            source.expect.side_effect = [["2000", "topic"], [str(LENGTH), "0", "0", "0"]]
            candidate.expect.side_effect = [
                ["2001"], [str(LENGTH), "500", "10", "50", "3"], [], [], [str(sent)]]
            self.launch.side_effect = [nullcontext(source), nullcontext(candidate)]
            payload.stat.return_value.st_size = LENGTH
            payload.open.return_value = io.BytesIO(data)
            valid = sent == 2 * LENGTH and data == b"seed"
            expected = nullcontext() if valid else self.assertRaises(ProtocolError)
            with self.subTest(sent=sent, data=data), ExitStack() as stack:
                stack.enter_context(patch.dict(seeding.os.environ, env))
                stack.enter_context(patch.object(Path, "mkdir"))
                stack.enter_context(patch.object(Path, "resolve", return_value=Path("probe")))
                stack.enter_context(patch.object(seeding, "managed_payload", return_value=payload))
                stack.enter_context(patch.object(seeding, "FIXTURE", digest))
                with expected, seeding.sender(Path("managed"), "managed") as sender:
                    self.assertEqual(sender.sink, [Path("probe"), "memory", str(MIB), "2001", "topic"])
                    payload.open.assert_not_called()
                    sender.passes = 2
                source.finish.assert_called_once_with()
                self.assertEqual(candidate.send.call_args_list,
                                 [call("go"), call("seed"), call("passes"), call("finish")])
                if sent == 2 * LENGTH:
                    candidate.finish.assert_called_once_with()
                    payload.open.assert_called_once_with("rb")
                else:
                    candidate.finish.assert_not_called()
                    payload.open.assert_not_called()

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
