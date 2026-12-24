"""Keep the writeback experiment bounded and observable without issuing real I/O."""

from collections import Counter
from contextlib import ExitStack, redirect_stderr
import io
import unittest
from unittest.mock import patch

from bench.baseline import writeback
from bench.baseline.run import parser

PAGE = 16 << 10
REGION = 256 << 10
MIB = 1 << 20


class Workloads(unittest.TestCase):
    def test_managed_writeback_never_accepts_a_test_policy_or_external_directory(self):
        top = parser()
        self.assertEqual(top.parse_args(["managed-writeback"]).command, "managed-writeback")
        for flag in ("--push", "--sync", "--path"):
            with self.subTest(flag=flag), redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit):
                    top.parse_args(["managed-writeback", flag, "4"])

    def test_only_known_layouts_and_explicit_push_intervals_are_accepted(self):
        top = parser()
        for layout in ("spread", "paired", "dense"):
            base = ["writeback", layout]
            args = top.parse_args(base)
            self.assertEqual((args.command, args.layout, args.push), ("writeback", layout, 0))
            for interval in (4, 8, 16, 64, 256, 1024):
                args = top.parse_args([*base, "--push", str(interval)])
                self.assertEqual((args.layout, args.push), (layout, interval))
                args = top.parse_args([*base, "--sync", str(interval)])
                self.assertEqual((args.push, args.sync), (0, interval))

    def test_invalid_workloads_and_external_targets_are_rejected_before_opening_a_file(self):
        top = parser()
        for arguments in ([], ["unknown"], ["dense", "--push"], ["dense", "--push", "0"],
                          ["spread", "--push", "32"], ["paired", "--push", "-1"],
                          ["dense", "--push", "8", "--sync", "4"],
                          ["dense", "--pu", "16"], ["dense", "--path", "payload"],
                          ["paired", "--allow-purge"], ["spread", "payload"]):
            with self.subTest(arguments=arguments), redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit) as error:
                    top.parse_args(["writeback", *arguments])
                self.assertEqual(error.exception.code, 2)
        with self.assertRaises(ValueError):
            writeback.offsets("unknown")

    def test_equal_page_counts_touch_one_or_two_distinct_pages_per_sparse_region(self):
        for layout, pages in (("spread", 1), ("paired", 2)):
            with self.subTest(layout=layout):
                locations = writeback.offsets(layout)
                self.assertIsInstance(locations, tuple)
                self.assertEqual(len(locations), 9216)
                self.assertEqual(len(set(locations)), 9216)
                self.assertTrue(all(0 <= at <= 2304 * MIB - PAGE and at % PAGE == 0
                                    for at in locations))
                regions = Counter(at // REGION for at in locations)
                self.assertEqual(len(regions), 9216 // pages)
                self.assertEqual(set(regions.values()), {pages})

    def test_dense_writes_visit_128_disjoint_mebibytes_out_of_order(self):
        locations = writeback.offsets("dense")
        self.assertIsInstance(locations, tuple)
        self.assertEqual(len(locations), 128)
        self.assertEqual(len(set(locations)), 128)
        self.assertTrue(all(at >= 0 and at % MIB == 0 for at in locations))
        self.assertNotEqual(locations, tuple(sorted(locations)))


class Transfers(unittest.TestCase):
    def setUp(self):
        self.events = []
        self.locations = (3 * PAGE, 0, PAGE, 4 * PAGE, 2 * PAGE)
        self.sizes = {}

        def store(fd, data, offset):
            self.assertEqual((fd, len(data)), (123, PAGE))
            self.assertEqual(int.from_bytes(data[:8], "little"), offset)
            self.events.append(offset)
            return self.sizes.get(offset, PAGE)

        def hint(fd):
            self.assertEqual(fd, 123)
            self.events.append("hint")

        stack = ExitStack()
        self.addCleanup(stack.close)
        stack.enter_context(patch.object(writeback, "stamp", return_value={}))
        stack.enter_context(patch.object(writeback.os, "pwrite", side_effect=store, create=True))
        self.hint = stack.enter_context(patch.object(writeback, "hint", side_effect=hint))

    def test_each_complete_interval_pushes_once_and_the_partial_tail_does_not(self):
        _, calls, pushes, stamps = writeback.transfer(123, self.locations, PAGE, 2)
        self.assertEqual((len(calls), len(pushes), list(stamps)), (5, 2, [0, 5]))
        self.assertEqual(self.events, [3 * PAGE, 0, "hint", PAGE, 4 * PAGE, "hint", 2 * PAGE])

    def test_disabling_pushes_preserves_the_order_of_every_write(self):
        _, calls, pushes, _ = writeback.transfer(123, self.locations, PAGE, 0)
        self.assertEqual((len(calls), pushes), (5, []))
        self.assertEqual(self.events, list(self.locations))
        self.hint.assert_not_called()

    def test_blocking_comparison_uses_fsync_instead_of_a_push(self):
        with patch.object(writeback.os, "fsync") as fence:
            writeback.transfer(123, self.locations, PAGE, 4, True)
            fence.assert_called_once_with(123)
        self.hint.assert_not_called()

    def test_a_short_write_stops_the_interval_without_a_retry_or_push(self):
        self.sizes[0] = PAGE - 1
        with self.assertRaises(ValueError):
            writeback.transfer(123, self.locations, PAGE, 2)
        self.assertEqual(self.events, [3 * PAGE, 0])
        self.hint.assert_not_called()

    def test_a_failed_push_propagates_once_and_stops_later_writes(self):
        failure = OSError("push failed")
        self.hint.side_effect = failure
        with self.assertRaises(OSError) as error:
            writeback.transfer(123, self.locations, PAGE, 2)
        self.assertIs(error.exception, failure)
        self.assertEqual(self.events, [3 * PAGE, 0])
        self.hint.assert_called_once_with(123)
