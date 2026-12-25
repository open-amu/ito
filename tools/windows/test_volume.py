"""A filtered or skipped test must never certify a Windows volume."""

from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
import stat
import unittest
from unittest.mock import patch

import volume

PARENT = r"D:\test folder\卷"
TEST = "directory::tests::flush_after_creating_a_file_and_subdirectory"
OK = f"test {TEST} ... ok\n"
NTFS = "ITO_DIRECTORY_FLUSH_OK NTFS\n"
REFS = "ITO_DIRECTORY_FLUSH_OK ReFS\n"


class VolumeTests(unittest.TestCase):
    def setUp(self):
        def replace(obj, name, **kwargs):
            mock = patch.object(obj, name, **kwargs)
            self.addCleanup(mock.stop)
            return mock.start()

        replace(volume.sys, "platform", new="win32")
        self.machine = replace(volume.platform, "machine", return_value="AMD64")
        self.resolve = replace(Path, "resolve", return_value=Path(PARENT))
        self.directory = replace(Path, "is_dir", return_value=True)
        self.info = replace(Path, "lstat")
        self.info.return_value.st_file_attributes = stat.FILE_ATTRIBUTE_DIRECTORY
        self.run = replace(volume.subprocess, "run")
        self.run.return_value.returncode = 0

    def test_both_volumes_require_the_exact_test_with_the_requested_parent(self):
        for name, receipt in (("NTFS", NTFS), ("ReFS", REFS)):
            self.run.return_value.stdout = f"running 1 test\n{OK}\n{receipt}\ntest result: ok.\n"
            with self.subTest(volume=name), redirect_stdout(StringIO()) as out:
                self.assertEqual(volume.main([name, PARENT]), 0)
                self.assertEqual(out.getvalue(), receipt)
                self.assertEqual(self.run.call_args.args[0], [
                    "cargo", "test", "--locked", "--target", "x86_64-pc-windows-msvc",
                    "-p", "ito-winfs-sys", "--lib", "--", "--exact", TEST, "--show-output",
                    "--test-threads=1", "--color=never", "--format=pretty"])
                env = self.run.call_args.kwargs["env"]
                self.assertEqual((env["ITO_FLUSH_VOLUME"], env["ITO_FLUSH_PARENT"]), (name, PARENT))

    def test_missing_duplicate_or_foreign_evidence_never_reports_success(self):
        for output in ("running 0 tests\n", NTFS, OK, OK * 2 + NTFS, OK + NTFS * 2,
                       OK + REFS, OK + NTFS + REFS, OK + "prefix " + NTFS, OK + NTFS.rstrip() + "!",
                       OK.replace("ok", "ignored") + NTFS, OK.replace(TEST, TEST + "_other") + NTFS):
            self.run.return_value.stdout = output
            with self.subTest(output=output), redirect_stdout(StringIO()) as out:
                with self.assertRaises(ValueError):
                    volume.main(["NTFS", PARENT])
                self.assertEqual(out.getvalue(), "")

    def test_failed_cargo_overrides_an_apparent_success(self):
        self.run.return_value.stdout = OK + NTFS
        self.run.return_value.returncode = 101
        with redirect_stdout(StringIO()) as out, self.assertRaisesRegex(ValueError, "101"):
            volume.main(["NTFS", PARENT])
        self.assertEqual(out.getvalue(), "")

    def test_failed_checks_report_the_reason_without_replaying_private_output(self):
        self.run.return_value.returncode = 101
        for message, expected in (("unexpected volume file system", "unexpected volume file system"),
                                  ("Error: Os { code: 5, ignored }", "system error 5")):
            self.run.return_value.stdout = f"{PARENT}\n{message}\n"
            with self.subTest(message=message), self.assertRaisesRegex(ValueError, expected) as err:
                volume.main(["NTFS", PARENT])
            self.assertNotIn(PARENT, str(err.exception))

    def test_wrong_arguments_or_host_cannot_start_cargo(self):
        for args in ([], ["NTFS"], ["NTFS", PARENT, "extra"], ["exFAT", PARENT]):
            with self.subTest(args=args), redirect_stderr(StringIO()) as err:
                self.assertEqual(volume.main(args), 2)
                self.assertIn("usage:", err.getvalue())
        with patch.object(volume.sys, "platform", "linux"), self.assertRaises(ValueError):
            volume.main(["NTFS", PARENT])
        self.machine.return_value = "ARM64"
        with self.assertRaises(ValueError):
            volume.main(["NTFS", PARENT])
        self.run.assert_not_called()

    def test_only_existing_local_drive_directories_reach_cargo(self):
        for path in ("", "relative", "D:relative", r"\folder", r"\\server\share\dir", r"\\?\D:\dir"):
            with self.subTest(path=path), self.assertRaises(ValueError):
                volume.main(["NTFS", path])
        self.resolve.assert_not_called()
        self.resolve.return_value = Path(r"\\server\share\dir")
        with self.assertRaises(ValueError):
            volume.main(["NTFS", PARENT])
        self.resolve.return_value = Path(PARENT)
        self.directory.return_value = False
        with self.assertRaises(ValueError):
            volume.main(["NTFS", PARENT])
        self.resolve.side_effect = FileNotFoundError
        with self.assertRaises(ValueError):
            volume.main(["NTFS", PARENT])
        self.run.assert_not_called()

    def test_short_names_may_expand_but_reparse_points_are_refused(self):
        short = r"D:\TESTFO~1\卷"
        self.assertTrue(volume.local_directory(short))
        self.info.return_value.st_file_attributes |= stat.FILE_ATTRIBUTE_REPARSE_POINT
        self.assertFalse(volume.local_directory(PARENT))
        self.run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
