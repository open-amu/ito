"""Guard offline fixture identity and the strict pipe evidence format."""

from hashlib import sha256
import subprocess
import sys
import unittest
from unittest.mock import patch

from check import report, records
from bench.network.capacity.resources import open_handles
from sample import MIB, metainfo


TIMING = ["ready", "active", "active", "timing 5000 20 350", "closed"]


class Layout(unittest.TestCase):
    def test_both_piece_sizes_reproduce_distinct_tagged_payloads_and_edge_splits(self):
        for width, digest in (
            (MIB, "35122f9726795d9f95d5588eeafdc4a782f65cafda92cabfd5d606c655d1f648"),
            (4 * MIB, "5cb95200f20ac44b6eb50fe324d5ebefb28275433789b1fd90915144f1cad50c"),
        ):
            with self.subTest(width=width):
                fixture = metainfo(width)
                self.assertEqual(sha256(fixture).hexdigest(), digest)
                self.assertEqual(fixture.count(b"6:length"), 4)
                self.assertNotIn(b"announce", fixture)

    def test_unknown_piece_sizes_cannot_select_a_different_dataset(self):
        for width in (0, MIB - 1, 4 * MIB + 1):
            with self.assertRaises(ValueError):
                metainfo(width)


class Evidence(unittest.TestCase):
    def test_observations_must_span_two_live_groups_and_every_pin_must_close(self):
        measured = report(TIMING, [3, 33, 31, 3], None)
        self.assertEqual(measured, dict(handles_before=3, handles_after=3, handles_active=31,
                                        recheck_ns=5000, remove_to_stop_ns=20,
                                        remove_to_close_ns=350))
        for counts in ([3, 4, 5, 4], [3, 3, 7, 3], [3, 8, 3], [2, 5, 6, 2], []):
            with self.assertRaises(ValueError):
                report(TIMING, counts, None)

    def test_impossible_or_excessive_timing_is_rejected_without_copying_diagnostics(self):
        for field in ("timing 0 10 15", "timing 1 20 12", "timing 1 0 1",
                      "timing 120000000001 100 200", "timing 200 100 120000000001",
                      "timing +50 10 20", "timing 200 100 private", "timing 200 100 200 extra"):
            with self.assertRaises(ValueError):
                report(TIMING[:3] + [field, "closed"], [3, 30, 30, 3], None)
        self.assertEqual(report(TIMING[:3] + ["timing 120000000000 1 1", "closed"],
                                [3, 30, 30, 3], None)["recheck_ns"], 120000000000)

    def test_a_crash_requires_explicit_reopening_and_cannot_yield_a_throughput_sample(self):
        for stage in ("stage", "reset", "recheck"):
            recovered = report(["ready", "recovered", "closed"], [3, 3], stage)
            self.assertEqual(recovered["interrupt"], stage)
            self.assertTrue(recovered["recovered"])
            self.assertNotIn("recheck_ns", recovered)
            for lines in (["ready", "closed"], ["ready", "held", "closed"], TIMING):
                with self.assertRaises(ValueError):
                    report(lines, [3, 3], stage)

    def test_partial_and_oversize_lines_cannot_be_confused_with_barriers(self):
        for length, newline in ((128, True), (129, True), (5, False)):
            command = [sys.executable, "-B", "-c", f"print('x'*{length}, end={repr(chr(10) if newline else '')})"]
            with subprocess.Popen(command, stdout=subprocess.PIPE) as child:
                if length == 128:
                    self.assertEqual(list(records(child)), ["x" * length])
                else:
                    with self.assertRaises(ValueError):
                        list(records(child))

    def test_darwin_observer_counts_only_numeric_fds_in_the_requested_process(self):
        with patch.object(sys, "platform", "darwin"), patch("bench.network.capacity.resources.subprocess.check_output") as lsof:
            lsof.return_value = b"p501\nfcwd\nftxt\nf0\nf1\nf2\nf10\n"
            self.assertEqual(open_handles(501), 4)
            with self.assertRaises(ValueError):
                open_handles(502)
