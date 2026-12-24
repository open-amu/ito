"""A missing guarantee or failed mount cannot become a successful volume result."""

import tempfile
from pathlib import Path
import unittest
from unittest.mock import patch

from bench.baseline.volumes import image, verify


class Mounts(unittest.TestCase):
    def test_owners_are_required_on_both_full_volume_types(self):
        for kind, driver, name in [("case", "apfs", "Case-sensitive APFS"),
                                   ("journaled", "hfs", "Journaled HFS+")]:
            props = dict(FilesystemName=name, FilesystemType=driver, GlobalPermissionsEnabled=True)
            verify(kind, props)
            for key, value in [("FilesystemName", driver), ("FilesystemType", "exfat"),
                               ("GlobalPermissionsEnabled", False)]:
                with self.assertRaises(ValueError):
                    verify(kind, {**props, key: value})

    def test_failure_after_attach_still_detaches_before_removing_the_image(self):
        with tempfile.TemporaryDirectory() as parent, patch("subprocess.run") as run:
            with patch("os.path.ismount", side_effect=[True, True, False]):
                with self.assertRaisesRegex(ValueError, "injected"):
                    with image(parent, "case"):
                        raise ValueError("injected")
            calls = [call.args[0] for call in run.call_args_list]
            self.assertEqual([args[1] for args in calls], ["create", "attach", "detach"])
            self.assertEqual(calls[1][3:5], ["-owners", "on"])
            self.assertFalse(list(Path(parent).iterdir()))

    def test_a_failed_detach_leaves_the_mount_and_backing_file_intact(self):
        with tempfile.TemporaryDirectory() as parent, patch("subprocess.run") as run:
            run.side_effect = [None, None, OSError("busy")]
            with patch("os.path.ismount", return_value=True), self.assertRaisesRegex(OSError, "busy"):
                with image(parent, "full") as mount:
                    disk = mount.parent / "fixture.sparseimage"
                    disk.touch()
                    (mount / "occupied").touch()
            self.assertTrue(disk.is_file())
            self.assertTrue((mount / "occupied").is_file())

    def test_a_missing_or_replaced_mount_never_authorizes_detach_or_disposal(self):
        for replacement in ("absent", "directory", "symlink"):
            with self.subTest(replacement=replacement), tempfile.TemporaryDirectory() as parent, \
                    patch("subprocess.run") as run, \
                    patch("os.path.ismount", side_effect=[True, replacement != "absent"]):
                with self.assertRaisesRegex(ValueError, "image mount changed"):
                    with image(parent, "full") as mount:
                        disk = mount.parent / "fixture.sparseimage"
                        disk.touch()
                        old = mount.with_name("original")
                        mount.rename(old)
                        if replacement == "directory":
                            mount.mkdir()
                        elif replacement == "symlink":
                            mount.symlink_to(old, target_is_directory=True)
                self.assertEqual([call.args[0][1] for call in run.call_args_list], ["create", "attach"])
                self.assertTrue(disk.is_file())

    def test_an_ambiguous_attach_failure_keeps_the_image_for_inspection(self):
        with tempfile.TemporaryDirectory() as parent, patch("subprocess.run") as run:
            run.side_effect = [None, OSError("lost reply")]
            with patch("os.path.ismount", return_value=True), \
                    self.assertRaisesRegex(ValueError, "unverified image attachment"):
                with image(parent, "full"):
                    self.fail("participant started without a confirmed mount")
            self.assertEqual(run.call_count, 2)
            self.assertEqual(len(list(Path(parent).glob("*/mount"))), 1)
