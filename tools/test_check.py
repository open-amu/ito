"""Prove that each platform runs its intended suites and fails closed."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import check


class EntryTests(unittest.TestCase):
    def test_dispatch_forwards_arguments_and_never_enters_core(self):
        for args, script in (
            (["native", "--mounted-data"], ["tools/native/check.py"]),
            (["platform", "x86_64-pc-windows-msvc", "--exercise"], ["tools/network/platforms.py"]),
            (["windows-io"], ["-m", "bench.file_io.diagnostic"]),
            (["windows-files", "admin"], ["tools/windows/contracts.py"]),
            (["windows-volume", "ReFS", r"D:\test volume"], ["tools/windows/volume.py"]),
            (["network", "wan", "--release"], ["tools/native/network.py"]),
            (["baseline", "session"], ["-m", "bench.baseline.run"]),
        ):
            with self.subTest(args=args), patch.object(check, "run") as run:
                self.assertEqual(check.main(args), 0)
                run.assert_called_once_with(sys.executable, "-B", *script, *args[1:])

    def test_a_foreign_working_directory_and_wrapper_links_preserve_refusals(self):
        with tempfile.TemporaryDirectory() as directory:
            entry = [sys.executable, "-B", check.ROOT / "tools/check.py"]
            if os.name == "posix":
                first = Path(directory) / "first"
                first.symlink_to(check.ROOT / "tools/check.sh")
                second = first.with_name("second link")
                second.symlink_to(first)
                entry = [second]
            for args in (["typo"], ["platform", "invalid"]):
                with self.subTest(args=args):
                    result = subprocess.run([*entry, *args], cwd=directory, capture_output=True)
                    self.assertEqual(result.returncode, 2, result.stderr)
                    self.assertIn(b"usage:", result.stderr)

    def test_windows_requires_the_native_msvc_host(self):
        with patch.object(check, "python"), patch.object(check, "architecture"), \
                patch.object(check, "rust") as rust, \
                patch.object(subprocess, "check_output", return_value="host: x86_64-pc-windows-gnu"):
            with self.assertRaisesRegex(ValueError, "msvc"):
                check.core(windows=True)
            rust.assert_not_called()

    def test_windows_tests_and_ignore_guard_cover_the_same_packages(self):
        host = "host: x86_64-pc-windows-msvc"
        selection = ["--target", host.split()[1]]
        with patch.object(check, "run") as run, patch.object(check, "architecture"), \
                patch.object(subprocess, "check_output", return_value=host), \
                patch.object(check, "ignored_tests", side_effect=[[], ["leftover: test"]]) as guard:
            with self.assertRaisesRegex(ValueError, "leftover"):
                check.core(windows=True)
            run.assert_any_call(sys.executable, "-B", "tools/style/test_style.py")
            self.assertEqual(guard.call_count, 2)
            guard.assert_any_call(check.ROOT / "Cargo.toml", selection)
            guard.assert_any_call(check.ROOT / "tests/Cargo.toml", selection)
            run.assert_any_call(sys.executable, "-B", "tools/windows/test_volume.py")
            run.assert_any_call(sys.executable, "-B", "tools/windows/test_contracts.py")
            run.assert_any_call(sys.executable, "-B", "tools/windows/test_native_cache.py")
            run.assert_any_call(sys.executable, "-B", "-m", "unittest", "discover", "-s", "bench/file_io")
            for manifest in ([], ["--manifest-path", "tests/Cargo.toml"]):
                run.assert_any_call("cargo", "test", *manifest, *selection, "--locked")
                run.assert_any_call("cargo", "clippy", *manifest, *selection, "--locked",
                                    "--all-targets", "--", "-D", "warnings")

    def test_unix_checks_both_locked_workspaces_and_each_tool_suite(self):
        with patch.object(check, "run") as run, patch.object(check, "architecture"):
            check.core(windows=False)
            run.assert_any_call(sys.executable, "-B", "tools/windows/test_volume.py")
            run.assert_any_call(sys.executable, "-B", "tools/windows/test_contracts.py")
            run.assert_any_call(sys.executable, "-B", "tools/windows/test_native_cache.py")
            run.assert_any_call(sys.executable, "-B", "-m", "unittest", "discover", "-s", "bench/file_io")
            for manifest in ([], ["--manifest-path", "tests/Cargo.toml"]):
                run.assert_any_call("cargo", "test", *manifest, "--workspace", "--locked")
                run.assert_any_call("cargo", "clippy", *manifest, "--workspace", "--locked",
                                    "--all-targets", "--", "-D", "warnings")
            for suite in ("tools/native", "tools/network", "bench/baseline", "bench/network/playback"):
                run.assert_any_call(sys.executable, "-B", "-m", "unittest", "discover", "-s", suite)

    def test_failed_subprocess_stops_the_sequence(self):
        with patch.object(subprocess, "run", side_effect=subprocess.CalledProcessError(17, "cargo")) as run:
            with self.assertRaises(subprocess.CalledProcessError) as raised:
                check.rust(["--workspace"])
            self.assertEqual(raised.exception.returncode, 17)
            self.assertEqual(run.call_count, 1)
            self.assertTrue(run.call_args.kwargs["check"])
            self.assertEqual(run.call_args.kwargs["cwd"], check.ROOT)


if __name__ == "__main__":
    unittest.main()
