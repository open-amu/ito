"""Refuse incomplete injections and ambiguous acceptance or stop evidence."""

from pathlib import Path
import signal
import unittest
from unittest.mock import Mock, patch

from bench.network.isolation.check import FIELDS, check, counters, execute, interrupt
from bench.network.playback.layout import LENGTH, MIB


HEALTHY = dict(healthy_bytes=MIB, accepted_ns=32, stopped_ns=64, receipts=3)
DISK = dict(HEALTHY, disk_error=1, disk_receipts=1, disk_failure_ns=64,
            unknown_committed=0, filler_bytes=112*MIB)
CUT = dict(HEALTHY, cut_bytes=MIB, disconnected_bytes=2*MIB,
           disconnect_ns=32, victim_accepted_ns=50, victim_stopped_ns=80)
BURST = dict(HEALTHY, offered=1024, imported=960, rejected=64, queued_bytes=7680 << 10,
             workers=8, import_ns=128, receipts=963)


class Isolation(unittest.TestCase):
    def test_extra_fields_and_malformed_counters_are_not_evidence(self):
        names = ["accepted_ns", "stopped_ns"]
        self.assertEqual(counters("healthy 1 2", "healthy", names), dict(zip(names, (1, 2))))
        for invalid in ("fault 1 2", "healthy 1", "healthy 1 2 3", "healthy  1 2",
                        "healthy -1 2", "healthy 01 2", "healthy 1.5 2", "healthy 1 2\n"):
            with self.assertRaises(ValueError):
                counters(invalid, "healthy", names)
        with self.assertRaises(ValueError):
            check(dict(DISK, unexpected=2), "disk", False)

    def test_only_an_uncertain_commit_may_already_have_a_receipt(self):
        for code in (1, 2, 3):
            check(dict(DISK, disk_error=code), "disk", False)
        check(dict(DISK, disk_error=2, unknown_committed=1), "disk", False)
        for key, value in (("disk_receipts", 0), ("disk_receipts", 65), ("disk_error", 4),
                           ("unknown_committed", 1), ("disk_failure_ns", 0), ("filler_bytes", 0)):
            with self.subTest(key=key), self.assertRaises(ValueError):
                check({**DISK, key: value}, "disk", False)

    def test_source_must_die_after_a_partial_download_and_healthy_stop_must_drain(self):
        check(CUT, "disconnect", False)
        for key, value in (("healthy_bytes", MIB-1), ("healthy_bytes", LENGTH), ("cut_bytes", 0),
                           ("disconnected_bytes", MIB-1), ("disconnected_bytes", LENGTH),
                           ("victim_stopped_ns", 1), ("accepted_ns", 0), ("stopped_ns", 31)):
            with self.subTest(key=key), self.assertRaises(ValueError):
                check({**CUT, key: value}, "disconnect", False)

    def test_only_a_supervised_kill_counts_as_source_loss(self):
        process = Mock()
        process.child.poll.return_value = 0
        with self.assertRaises(ValueError):
            interrupt(process)
        process.child.kill.assert_not_called()
        process.child.poll.return_value = None
        process.child.wait.return_value = 0
        with self.assertRaises(ValueError):
            interrupt(process)
        process.child.wait.return_value = -signal.SIGKILL
        interrupt(process)

    def test_every_admitted_command_survives_and_every_refusal_is_counted(self):
        small = dict(BURST, offered=64, imported=56, rejected=8, workers=4, receipts=59)
        check(BURST, "import", False)
        check(small, "import", True)
        self.assertEqual(FIELDS, DISK.keys() | CUT.keys() | BURST.keys())
        with self.assertRaises(ValueError):
            check(small, "import", False)
        for key in BURST:
            with self.subTest(key=key), self.assertRaises(ValueError):
                check({**BURST, key: 0}, "import", False)
        with self.assertRaises(ValueError):
            check(dict(BURST, queued_bytes=(7680 << 10)+1), "import", False)

    def test_unknown_workloads_do_not_acquire_any_resources(self):
        with patch("bench.network.isolation.check.image") as image:
            for mode, smoke in (("unexpected", False), ("disk", 1)):
                with self.assertRaises(ValueError):
                    execute(Path(), mode, smoke=smoke)
            image.assert_not_called()

    def test_the_image_uses_the_parent_reserved_for_mounts(self):
        with patch("bench.network.isolation.check.image") as image:
            image.return_value.__enter__.side_effect = OSError("mount unavailable")
            root = Path.cwd().parent
            with self.assertRaises(OSError):
                execute(Path(), "disk", image_parent=root)
            image.assert_called_once_with(root, "full")
