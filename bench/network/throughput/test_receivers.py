"""A fanout wave needs overlapping, independently verified transfers on every pipe."""

from contextlib import ExitStack, contextmanager, nullcontext
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import ANY, Mock, call, patch

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[2])]
from bench.network.throughput import seeding
from bench.network.throughput.seeding import LENGTH, MIB, ProtocolError
import receivers


BLOCKS = LENGTH // 16384
PIECES = LENGTH // MIB
ARRIVAL = [BLOCKS, 400000, PIECES - 1, 6300, 100, 100, 100, *([50000] * 8)]
PAYLOAD = Path("candidate/sample.bin")


class Wave(unittest.TestCase):
    def setUp(self):
        stack = ExitStack()
        self.addCleanup(stack.close)
        self.events = Mock()
        self.events.peer.child.pid = 42
        self.trial = seeding.Sender(self.events.peer, "managed", PAYLOAD, 0, ["probe", "memory"])
        self.trial.passes = 1
        stack.enter_context(patch.object(receivers.tempfile, "TemporaryDirectory",
                                         return_value=nullcontext("work")))
        stack.enter_context(patch.object(receivers, "Peer", self.sink))
        stack.enter_context(patch.object(receivers, "residency", self.events.cache))
        stack.enter_context(patch.object(receivers, "rusage", self.events.usage))
        self.events.cache.prepare.return_value = dict(total_pages=4096)
        self.events.cache.confirm.return_value = 4096
        self.events.usage.sample.side_effect = [Mock(cpu_ns=1, read_bytes=10),
                                                Mock(cpu_ns=6, read_bytes=12, footprint=100)]
        self.clock = stack.enter_context(patch.object(receivers, "time")).monotonic_ns
        self.clock.side_effect = [100000, 110000, 120000, 550000, 570000]
        self.ports = [str(4000 + i) for i in range(8)]
        self.report = [3 * LENGTH, 7, PIECES, 100, 2 * BLOCKS - PIECES, PIECES, LENGTH]
        self.events.peer.expect.side_effect = lambda *_: list(map(str, self.report))

    @contextmanager
    def sink(self, path, *args):
        self.assertEqual((path.parent, args), (Path("work"), ("probe", "memory")))
        index = int(path.name)
        peer = getattr(self.events, "sink" + path.name)
        peer.expect.side_effect = [[self.ports[index]], [str(LENGTH), "409", "9", "50"],
                                   list(map(str, ARRIVAL))]
        try:
            yield peer
        finally:
            self.events.reap(index)

    def test_every_receiver_starts_before_any_reply_and_verifies_after_metering(self):
        row = receivers.sample(self.trial, 2)
        self.assertEqual(self.events.mock_calls, [
            call.cache.prepare(PAYLOAD, "hot"), call.sink0.expect("ready", 1),
            call.sink1.expect("ready", 1), call.cache.confirm(PAYLOAD, "hot", ANY),
            call.usage.sample(42), call.peer.send("serve-2"), call.sink0.send("go"),
            call.sink1.send("go"), call.sink0.expect("received", 4), call.sink1.expect("received", 4),
            call.usage.sample(42), call.sink0.send("verify"), call.sink0.expect("arrival", 15),
            call.sink0.finish(), call.sink1.send("verify"), call.sink1.expect("arrival", 15),
            call.sink1.finish(), call.reap(1), call.reap(0), call.peer.expect("pass", 7)])
        self.assertEqual([(r["go_ns"], r["reply_ns"]) for r in row["peers"]],
                         [(10000, 450000), (20000, 470000)])
        self.assertEqual((row["elapsed_ns"], row["overlap_ns"]), (470000, 340000))
        self.assertEqual((row["bytes"], row["receivers"], self.trial.passes), (2 * LENGTH, 2, 3))
        self.assertEqual((row["cpu_ns"], row["disk_read"], row["footprint"]), (5, 2, 100))

    def test_all_four_receivers_must_verify_and_advance_the_shared_sender(self):
        self.clock.side_effect = [100000, 110000, 120000, 130000, 140000, 550000, 570000, 580000, 600000]
        self.report[0] = 5 * LENGTH
        self.report[4] = 4 * BLOCKS - PIECES
        row = receivers.sample(self.trial, 4)
        self.events.peer.send.assert_called_once_with("serve-4")
        for i in range(4):
            peer = getattr(self.events, f"sink{i}")
            self.assertEqual(peer.send.call_args_list, [call("go"), call("verify")])
            peer.finish.assert_called_once_with()
        self.assertEqual(self.events.reap.call_args_list, [call(i) for i in (3, 2, 1, 0)])
        self.assertEqual((row["overlap_ns"], row["bytes"], self.trial.passes), (310000, 4 * LENGTH, 5))

    def test_eight_independent_receivers_must_overlap_and_release_every_pipe(self):
        self.clock.side_effect = [100000, *range(110000, 190000, 10000), *range(550000, 630000, 10000)]
        self.report[0] = 9 * LENGTH
        self.report[4] = 8 * BLOCKS - PIECES
        row = receivers.sample(self.trial, 8)
        self.events.peer.send.assert_called_once_with("serve-8")
        self.assertEqual((row["overlap_ns"], row["bytes"], self.trial.passes), (290000, 8 * LENGTH, 9))
        self.assertEqual(self.events.reap.call_args_list, [call(i) for i in reversed(range(8))])
        for i in range(8):
            getattr(self.events, f"sink{i}").finish.assert_called_once_with()

    def reject(self):
        with self.assertRaises(ProtocolError):
            receivers.sample(self.trial, 2)
        self.assertEqual(self.trial.passes, 1)
        self.assertEqual(self.events.reap.call_args_list, [call(1), call(0)])

    def test_equal_endpoints_do_not_prove_concurrent_payload(self):
        self.clock.side_effect = [100000, 110000, 120000, 550000, 910000]
        self.reject()

    def test_an_arrival_longer_than_its_own_pipe_interval_invalidates_the_wave(self):
        self.clock.side_effect = [100000, 110000, 120000, 509999, 570000]
        self.reject()

    def test_duplicate_ports_close_both_receivers_before_sending(self):
        self.ports[1] = self.ports[0]
        self.reject()
        self.events.peer.send.assert_not_called()
        self.events.sink0.send.assert_not_called()

    def test_a_failed_receiver_prevents_accounting_even_after_its_neighbour_verified(self):
        self.events.sink1.finish.side_effect = ProtocolError("wrong content")
        self.reject()
        self.events.sink0.finish.assert_called_once_with()
        self.events.peer.expect.assert_not_called()

    def test_one_copy_of_block_counters_cannot_account_for_two_copies_of_data(self):
        self.report[4] = BLOCKS - PIECES
        self.reject()

    def test_cumulative_bytes_must_include_both_copies_and_the_prior_wave(self):
        self.report[0] = 2 * LENGTH
        self.reject()


class Publication(unittest.TestCase):
    @contextmanager
    def sender(self, root, mode, *, group):
        self.assertTrue(group)
        self.assertEqual(root, Path("work") / mode)
        yield mode
        self.output.assert_not_called()
        self.closed.append(mode)
        if mode == "bare" and self.fail_final:
            raise ProtocolError("incorrect total uploaded")

    def run_waves(self, fail_final=False):
        self.fail_final = fail_final
        self.closed = []
        with ExitStack() as stack:
            stack.enter_context(patch.object(sys, "platform", "darwin"))
            stack.enter_context(patch.object(seeding.tempfile, "TemporaryDirectory",
                                             return_value=nullcontext("work")))
            stack.enter_context(patch.object(seeding, "sender", self.sender))
            stack.enter_context(patch.object(receivers, "sample",
                                             lambda mode, n: dict(mode=mode, receivers=n)))
            self.output = stack.enter_context(patch.object(seeding, "print", create=True))
            seeding.main("receivers")

    def test_fanout_and_sender_order_reverse_before_both_senders_close_and_publish(self):
        self.run_waves()
        self.assertEqual(self.closed, ["managed", "bare"])
        rows = [json.loads(entry.args[0]) for entry in self.output.call_args_list]
        self.assertEqual([(r["wave"], r["receivers"], r["mode"]) for r in rows], [
            (0, 1, "bare"), (0, 1, "managed"), (1, 2, "managed"), (1, 2, "bare"),
            (2, 4, "bare"), (2, 4, "managed"), (3, 8, "managed"), (3, 8, "bare"),
            (4, 8, "bare"), (4, 8, "managed"), (5, 4, "managed"), (5, 4, "bare"),
            (6, 2, "bare"), (6, 2, "managed"), (7, 1, "managed"), (7, 1, "bare")])

    def test_failure_of_the_last_sender_discards_even_the_first_wave(self):
        with self.assertRaises(SystemExit):
            self.run_waves(fail_final=True)
        self.assertEqual(self.closed, ["managed", "bare"])
        self.output.assert_not_called()


if __name__ == "__main__":
    unittest.main()
