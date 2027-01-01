"""Prove that each platform runs its intended suites and fails closed."""

from contextlib import suppress
import os
from pathlib import Path
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import check


class EntryTests(unittest.TestCase):
    def test_dispatch_forwards_arguments_and_never_enters_core(self):
        for args, script in (
            (["bindings"], ["tools/native/bindings.py"]),
            (["mobile", "aarch64-apple-ios-sim"], ["tools/native/mobile.py"]),
            (["native", "--mounted-data"], ["tools/native/check.py"]),
            (["platform", "x86_64-pc-windows-msvc", "--exercise"], ["tools/network/platforms.py"]),
            (["windows-writeback", "--run"], ["-m", "bench.file_io.stalls"]),
            (["file-reopen", "--run"], ["-m", "bench.file_io.reopen"]),
            (["windows-io"], ["-m", "bench.file_io.diagnostic"]),
            (["windows-files", "admin"], ["tools/windows/contracts.py"]),
            (["windows-volume", "ReFS", r"D:\test volume"], ["tools/windows/volume.py"]),
            (["network", "wan", "--release"], ["tools/native/network.py"]),
            (["baseline", "session"], ["-m", "bench.baseline.run"]),
        ):
            argv = [sys.executable, "-B", *script, *args[1:]]
            with self.subTest(args=args), patch.object(check, "core") as core, \
                    patch.object(os, "chdir") as chdir, patch.object(os, "execv", side_effect=SystemExit) as replace, \
                    patch.object(subprocess, "Popen") as spawn:
                if sys.platform == "win32":
                    spawn.return_value.wait.return_value = 0
                    self.assertEqual(check.main(args), 0)
                    spawn.assert_called_once_with(argv, cwd=check.ROOT)
                else:
                    with self.assertRaises(SystemExit):
                        check.main(args)
                    chdir.assert_called_once_with(check.ROOT)
                    replace.assert_called_once_with(sys.executable, argv)
                core.assert_not_called()

    def test_windows_interrupt_keeps_waiting_and_returns_the_tool_status(self):
        with patch.object(sys, "platform", "win32"), patch.object(subprocess, "Popen") as spawn:
            child = spawn.return_value
            child.wait.side_effect = [KeyboardInterrupt, 17]
            self.assertEqual(check.main(["native"]), 17)
            self.assertEqual(child.wait.call_count, 2)
            child.kill.assert_not_called()
            child.terminate.assert_not_called()

    @unittest.skipUnless(os.name == "posix", "POSIX process groups")
    def test_interrupting_the_entry_or_group_allows_the_tool_to_finish_cleanup(self):
        for target in ("entry", "group"):
            with self.subTest(target=target), tempfile.TemporaryDirectory() as directory:
                tools = Path(directory) / "tools"
                (tools / "native").mkdir(parents=True)
                (tools / "style").symlink_to(check.ROOT / "tools/style")
                entry = tools / "check.py"
                shutil.copyfile(check.__file__, entry)
                (tools / "native/check.py").write_text("""\
from pathlib import Path
import signal
import time

signal.signal(signal.SIGINT, signal.default_int_handler)
try:
    print("ready", flush=True)
    signal.pause()
except KeyboardInterrupt:
    raise SystemExit(17)
finally:
    time.sleep(1)
    Path("cleaned").touch()
""", encoding="utf-8")
                with subprocess.Popen([sys.executable, "-B", entry, "native"], cwd=tools,
                                      stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                      start_new_session=True) as process:
                    try:
                        self.assertTrue(select.select([process.stdout], [], [], 10)[0])
                        self.assertEqual(process.stdout.readline(), b"ready\n")
                        send = os.kill if target == "entry" else os.killpg
                        send(process.pid, signal.SIGINT)
                        _, errors = process.communicate(timeout=10)
                    except BaseException:
                        with suppress(ProcessLookupError):
                            os.killpg(process.pid, signal.SIGKILL)
                        raise
                    self.assertTrue((Path(directory) / "cleaned").is_file(), errors)
                    self.assertEqual(process.returncode, 17, errors)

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

    def test_windows_ci_jobs_together_run_exactly_the_local_checks(self):
        def commands(*parts):
            with patch.object(sys, "platform", "win32"), patch.object(check, "run") as run, \
                    patch.object(check, "architecture") as architecture, \
                    patch.object(subprocess, "check_output", return_value="host: " + check.WINDOWS_TARGET) as host, \
                    patch.object(check, "ignored_tests", return_value=[]) as ignored:
                for args in parts:
                    self.assertEqual(check.main(args), 0)
                self.assertEqual(host.call_count, len(parts))
                return run.call_args_list, ignored.call_args_list, architecture.call_count

        local = commands([])
        workspace = commands(["windows-core", "workspace"])
        contracts = commands(["windows-core", "contracts"])
        self.assertEqual(workspace[1][0].args[0], check.ROOT / "Cargo.toml")
        self.assertEqual(contracts[1][0].args[0], check.ROOT / "tests/Cargo.toml")
        self.assertEqual(local, tuple(a + b for a, b in zip(workspace, contracts)))

    def test_an_incomplete_or_foreign_windows_selection_never_runs_a_partial_suite(self):
        for platform, parts in [("win32", []), ("win32", ["test"]), ("win32", ["workspace", "extra"]),
                                ("darwin", ["workspace"])]:
            with patch.object(sys, "platform", platform), patch.object(check, "run") as run:
                self.assertEqual(check.main(["windows-core", *parts]), 2)
                run.assert_not_called()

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
            for name in ("throughput", "playback"):
                run.assert_any_call(sys.executable, "-B", "-m", "unittest", "discover",
                                    "-s", "bench/network/" + name)
            for name in ("network", "linkage"):
                run.assert_any_call(sys.executable, "-B", "-m", "unittest", "discover",
                                    "-s", "tools/native", "-p", f"test_{name}.py")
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
            for suite in ("tools/ci", "tools/native", "tools/network", "bench/baseline", "bench/network/playback"):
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
