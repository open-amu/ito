"""A single combined reply must not consume a second owner turn or stale counters."""

from pathlib import Path
import sys
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from bench.network.contention.snapshot import negotiate
from bench.network.throughput.channel import COUNTERS
from bench.network.throughput.timeline import Timeline


def reply(accepted, jobs):
    counts = [jobs if field == "jobs" else 0 for field in COUNTERS]
    return [str(n) for n in [accepted, 0, 0, 1, *counts, *range(65)]]


class Sampling(unittest.TestCase):
    def test_one_command_includes_the_zero_sample_and_replaces_all_counters(self):
        peer = Mock()
        peer.expect.side_effect = [["37001", "1", "2"], reply(0, 0), reply(1024, 64)]
        listener, version, source = negotiate(peer)
        self.assertEqual((listener, version), ("37001", 2))
        checkpoint = Mock(return_value=True)
        with patch("bench.network.throughput.timeline.time.monotonic_ns",
                   side_effect=[0, 1, 5, 12, 20, 30, 40]):
            timeline = Timeline(source, checkpoint, True)
            self.assertTrue(timeline.capture())
            self.assertTrue(timeline.capture())
        self.assertEqual([item.args for item in peer.send.call_args_list],
                         [("snapshot",), ("snapshot",)])
        self.assertEqual([item.args[1] for item in checkpoint.call_args_list], [0, 1])
        self.assertEqual([(row["accepted_bytes"], row["jobs"], row["sample_ns"])
                          for row in timeline.samples], [(0, 0, 11), (1024, 64, 20)])
        self.assertEqual(timeline.samples[1]["batches"], list(range(65)))
        with self.assertRaises(ValueError):
            source.stats()

    def test_legacy_headers_keep_the_original_two_calls(self):
        peer = Mock()
        peer.expect.return_value = ["37001", "1"]
        peer.sample.return_value = (0, 0, 0, 1)
        peer.stats.return_value = {"jobs": 0}
        listener, version, source = negotiate(peer)
        self.assertEqual((listener, version), ("37001", 1))
        self.assertTrue(Timeline(source, Mock(return_value=True), True).capture())
        peer.sample.assert_called_once_with()
        peer.stats.assert_called_once_with()
        peer.send.assert_not_called()

    def test_unknown_versions_and_wrong_identity_counts_fail_before_start(self):
        for header in ("1 1 3", "1 2", "1 0 2", "0 1 2", "65536 1", "1 1 2 2"):
            peer = Mock()
            peer.expect.return_value = header.split()
            with self.assertRaises(ValueError):
                negotiate(peer)
            peer.send.assert_not_called()

    def test_damaged_replies_do_not_trigger_legacy_fallback_or_a_second_send(self):
        valid = reply(0, 0)
        for row in (valid[:-1], valid + ["0"], ["-1", *valid[1:]],
                    ["0", "0", "1", *valid[3:]], [*valid[:-1], str(2**64)]):
            peer = Mock()
            peer.expect.side_effect = [["1", "1", "2"], row]
            _, _, source = negotiate(peer)
            with self.assertRaises(ValueError):
                source.sample()
            peer.send.assert_called_once_with("snapshot")
            peer.stats.assert_not_called()

    def test_an_unconsumed_observation_cannot_be_replaced(self):
        peer = Mock()
        peer.expect.side_effect = [["1", "1", "2"], reply(0, 0)]
        _, _, source = negotiate(peer)
        source.sample()
        with self.assertRaises(ValueError):
            source.sample()
        peer.send.assert_called_once_with("snapshot")


if __name__ == "__main__":
    unittest.main()
