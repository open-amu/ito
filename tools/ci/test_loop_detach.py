"""Run the remount harness against a controlled, unprivileged loop slot."""

import errno
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent


@unittest.skipUnless(os.name == "posix", "shell harness for Linux replays")
class DisconnectTests(unittest.TestCase):
    def run_hook(self, event):
        # Restrict the probe to the disconnect function. Nothing outside
        # this temporary directory can be mounted, queried or pending.
        script = (HERE / "remount.sh").read_text(encoding="utf-8")
        begin = script.index("disconnect() {")
        code = script[begin:script.index("cleanup() {", begin)]
        code = code.replace("/sys/class/block", "block")
        with tempfile.TemporaryDirectory() as directory:
            return subprocess.run(["sh", "-eu", "-c", r'''
                device=/dev/loop7
                mounted=no
                image="$PWD/test.img"
                volume=volume
                pending=
                mkdir -p block/loop7/loop
                echo "$image" >block/loop7/loop/backing_file
                mountpoint() { return 1; }
                admin() {
                    printf '%s\n' "$*"
                    test "$1" != losetup || test "$event" != lost
                }
                python3() {
                    test "$*" = "-I tools/ci/loop_detach.py /dev/loop7 $image" || exit 4
                    printf '%s\n' observe
                    test "$event" = completed
                }
            ''' + code + r'''
                result=0
                disconnect || result=$?
                disconnect || result=$?
                echo "result=$result device=$device pending=$pending"
                exit "$result"
            '''], env={**os.environ, "event": event}, cwd=directory, capture_output=True, text=True)

    def test_an_unconfirmed_attach_keeps_the_image_and_never_detaches_the_slot(self):
        script = (HERE / "remount.sh").read_text(encoding="utf-8")
        code = script[script.index("disconnect() {"):script.index("cleanup() {")]
        code += script[script.index("attach() {"):script.index("require_conflict() {")]
        with tempfile.TemporaryDirectory() as directory:
            result = subprocess.run(["sh", "-eu", "-c", r"""
                volume=volume
                image=test.img
                mounted=no
                device=
                pending=
                mountpoint() { return 1; }
                admin() { echo "$*"; return 1; }
                mount_loop() { echo mount; }
            """ + code + r"""
                trap 'trap - EXIT; if disconnect; then echo removed; exit 0; else exit 1; fi' EXIT
                attach /dev/loop9
            """], cwd=directory, capture_output=True, text=True)
        self.assertEqual(result.stdout.splitlines(), ["losetup /dev/loop9 test.img"])
        self.assertEqual(result.returncode, 1)

    def test_an_empty_udev_queue_is_not_the_end_of_a_delayed_detach(self):
        run = self.run_hook("completed")
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(run.stdout.splitlines(), [
            "losetup --detach /dev/loop7", "observe", "result=0 device= pending="])

    def test_a_failed_observation_or_lost_detach_is_never_reissued_by_cleanup(self):
        for event in ("lost", "held"):
            with self.subTest(event=event):
                run = self.run_hook(event)
                self.assertEqual(run.returncode, 1, run.stderr)
                self.assertEqual(run.stdout.count("losetup --detach"), 1)
                self.assertIn("result=1 device= pending=/dev/loop7", run.stdout)


class RemovalTests(unittest.TestCase):
    def check(self, readings, times, *, settle_ok=True):
        import loop_detach
        privilege = patch.object(loop_detach.os, "geteuid", return_value=123, create=True)
        with privilege, patch.object(loop_detach, "backing", side_effect=readings) as read, \
                patch.object(loop_detach.time, "monotonic", side_effect=times), \
                patch.object(loop_detach.time, "sleep") as pause, \
                patch.object(loop_detach.subprocess, "run") as settle:
            if not settle_ok:
                settle.side_effect = subprocess.CalledProcessError(1, ["udevadm"])
            loop_detach.wait("/dev/loop7", "test.img")
            self.assertEqual(settle.call_args.args[0][-3:], ["udevadm", "settle", "--timeout=10"])
            self.assertTrue(settle.call_args.kwargs["check"])
            self.assertEqual(settle.call_args.kwargs["timeout"], 10)
            return read.call_count, pause.call_count

    def test_only_an_absent_mapping_on_a_visible_slot_proves_release(self):
        import loop_detach
        with tempfile.TemporaryDirectory() as root:
            slot = Path(root) / "loop7"
            with self.assertRaises(FileNotFoundError):
                loop_detach.backing(slot)
            path = slot / "loop/backing_file"
            path.parent.mkdir(parents=True)
            path.write_bytes(b"owned file.img" + bytes([10]))
            self.assertEqual(loop_detach.backing(slot), "owned file.img")
            path.unlink()
            self.assertIsNone(loop_detach.backing(slot))

    def test_a_late_kernel_release_after_settle_is_observed_without_another_detach(self):
        self.assertEqual(self.check(["test.img", None], [3, 4, 4.1]), (2, 1))

    def test_settle_and_the_last_reference_share_the_original_ten_seconds(self):
        for readings in (["test.img", None], ["test.img", "test.img"]):
            with self.subTest(readings=readings), self.assertRaises(TimeoutError):
                self.check(readings, [3, 12.999, 13])
        with self.assertRaises(subprocess.CalledProcessError):
            self.check([], [3], settle_ok=False)

    def test_a_mapping_removed_between_open_and_read_still_needs_confirmed_absence(self):
        removed = OSError(errno.ENODEV, "disappeared")
        self.assertEqual(self.check([removed, None], [3, 4, 5]), (2, 1))
        with self.assertRaises(TimeoutError):
            self.check([removed, removed], [3, 12, 13])

    def test_a_reassigned_slot_or_failed_read_never_counts_as_a_detach(self):
        with self.assertRaises(RuntimeError):
            self.check(["other.img", None], [3, 4])
        with self.assertRaises(PermissionError):
            self.check([PermissionError()], [3, 4])
