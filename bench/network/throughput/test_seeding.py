"""Only complete, separately verified hot and cold uploads may be reported."""

from contextlib import ExitStack, nullcontext
import hashlib
import io
from pathlib import Path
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


class Arrivals(unittest.TestCase):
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

    def test_cold_reads_track_confirmed_fills_and_hot_reads_keep_the_payload_ceiling(self):
        for mode, misses in (("managed", 48), ("managed", 63), ("managed", 65), ("bare", None)):
            expected = misses * MIB if misses else LENGTH
            cold = (99 * expected + 99) // 100
            hot = LENGTH // 100
            report = [2 * LENGTH]
            if misses:
                report.extend([7, misses, 123, BLOCKS - misses, misses, expected])
            self.events.peer.expect.return_value = list(map(str, report))
            for condition, read, valid in (("cold", cold, True), ("cold", cold - 1, False),
                                           ("hot", hot, True), ("hot", hot + 1, False)):
                with self.subTest(mode=mode, misses=misses, condition=condition, read=read):
                    self.receiver()
                    self.events.cache.confirm.return_value = 4096 if condition == "hot" else 0
                    self.events.usage.side_effect = [Mock(cpu_ns=1, read_bytes=10),
                                                     Mock(cpu_ns=2, read_bytes=10 + read)]
                    sender = seeding.Sender(self.events.peer, mode, PAYLOAD, 30, ["probe", "memory"])
                    sender.passes = 1
                    if valid:
                        row = sender.sample(condition)
                        self.assertEqual(row["disk_read"], read)
                        self.assertEqual(row.get("upload_read_bytes"), expected if misses else None)
                    else:
                        with self.assertRaises(ProtocolError):
                            sender.sample(condition)
                    self.assertEqual(sender.passes, 2 if valid else 1)
                    self.events.sink.send.assert_called_with("verify")
                    self.output.assert_not_called()

    def test_a_reduced_cold_read_counter_cannot_discount_unaccounted_cache_hits(self):
        self.receiver()
        self.sender.passes = 1
        self.events.peer.expect.return_value = list(map(str, [
            2 * LENGTH, 7, 49, 123, BLOCKS - 49, 49, 48 * MIB]))
        self.events.usage.side_effect = [Mock(cpu_ns=1, read_bytes=0), Mock(cpu_ns=2, read_bytes=48 * MIB)]
        with self.assertRaises(ProtocolError):
            self.sender.sample("cold")
        self.assertEqual(self.sender.passes, 1)
        self.events.sink.finish.assert_called_once_with()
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


if __name__ == "__main__":
    unittest.main()
