"""A build or empty test selection cannot attest platform trust."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch

import platforms
import store_desktop


class AndroidArchiveTests(unittest.TestCase):
    def test_each_host_uses_its_own_ndk_tools_for_the_same_arm64_target(self):
        for host, tag in [("linux", "linux-x86_64"), ("darwin", "darwin-x86_64")]:
            with (self.subTest(host=host), tempfile.TemporaryDirectory() as directory,
                  patch.object(platforms.sys, "platform", host),
                  patch.dict(os.environ, ANDROID_NDK_HOME=directory)):
                tools = Path(directory) / "toolchains/llvm/prebuilt" / tag / "bin"
                tools.mkdir(parents=True)
                compiler = tools / "aarch64-linux-android24-clang"
                compiler.touch()
                with self.assertRaisesRegex(RuntimeError, "NDK"):
                    platforms.configure_android()
                (tools / "llvm-ar").touch()
                platforms.configure_android()
                self.assertEqual(os.environ["CC_aarch64_linux_android"], str(compiler))
                self.assertEqual(os.environ["CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER"], str(compiler))
                self.assertEqual(os.environ["AR_aarch64_linux_android"], str(tools / "llvm-ar"))

    def test_a_macos_archive_build_never_starts_the_linux_emulator_fixture(self):
        args = ["platforms.py", "aarch64-linux-android", "--exercise"]
        with (patch.object(platforms.sys, "platform", "darwin"), patch.object(platforms.sys, "argv", args),
              patch("argparse.ArgumentParser.error", side_effect=ValueError),
              patch.object(platforms, "configure_android") as setup, self.assertRaises(ValueError)):
            platforms.check()
        setup.assert_not_called()


class PlatformTrustTests(unittest.TestCase):
    def setUp(self):
        binary = str(Path(__file__).resolve())
        self.artifact = json.dumps({"executable": binary, "target": {"name": "ito_tracker"}})
        self.success = f"test {platforms.TRUST_TEST} ... ok"
        self.control = f"test {platforms.TRUST_CONTROL} ... ok"
        self.arguments = (binary, "--exact", platforms.TRUST_TEST, "--test-threads=1", "--color=never")
        self.desktop = [*self.arguments[:3], platforms.TRUST_CONTROL, *self.arguments[3:]]

    def test_the_simulator_executes_its_own_artifact(self):
        spawn = Mock(return_value=self.success)
        with patch.object(subprocess, "check_output", return_value=self.artifact) as build, patch("builtins.print"):
            platforms.exercise_trust("aarch64-apple-ios-sim", spawn)
        build.assert_called_once()
        self.assertIn("aarch64-apple-ios-sim", build.call_args.args[0])
        spawn.assert_called_once_with(*self.arguments)

    def test_a_missing_or_ignored_test_cannot_attest_a_desktop_run(self):
        for result in ("running 0 tests", self.success, self.control, "another test ... ok",
                       self.success + "\n" + self.control.replace("ok", "ignored"),
                       "\n".join((self.control, self.success, self.control))):
            with (self.subTest(result=result), self.assertRaisesRegex(RuntimeError, "not exercised"),
                  patch.object(subprocess, "check_output", side_effect=[self.artifact, result]) as run):
                platforms.exercise_trust("x86_64-pc-windows-msvc")
            self.assertEqual(run.call_args.args[0], self.desktop)

    def test_all_desktop_verifiers_require_both_controls_in_either_output_order(self):
        for target in ("x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu", "aarch64-apple-darwin"):
            result = self.control + "\r\n" + self.success + "\r\n"
            with (self.subTest(target=target), patch("builtins.print") as log,
                  patch.object(subprocess, "check_output", side_effect=[self.artifact, result]) as run):
                platforms.exercise_trust(target)
                self.assertEqual(run.call_args.args[0], self.desktop)
                self.assertEqual(log.call_count, 2)


class WindowsStoreTests(unittest.TestCase):
    target = "x86_64-pc-windows-msvc"
    binary = str(Path(__file__).resolve())

    def artifact(self, name):
        return json.dumps({"executable": self.binary, "target": {"name": name}})

    def test_the_windows_probe_runs_after_all_dpapi_cases_in_the_system_store_binary(self):
        receipts = "\r\n".join(f"test {name} ... ok" for name in reversed(platforms.DPAPI_TESTS))
        results = [self.artifact("ito_credentials"), receipts, self.artifact("system_store_probe")]
        with (patch.object(platforms, "exercise_trust") as trust,
              patch.object(subprocess, "check_output", side_effect=results) as run,
              patch.object(store_desktop, "check") as probe, patch("builtins.print")):
            platforms.run_fixture(self.target)
        trust.assert_called_once_with(self.target)
        build, execute, _ = run.call_args_list
        self.assertIn("system-store", build.args[0])
        self.assertIn("--lib", build.args[0])
        self.assertIn(self.target, build.args[0])
        self.assertEqual(execute.args[0], [self.binary, "--exact", *platforms.DPAPI_TESTS,
                                          "--test-threads=1", "--color=never"])
        probe.assert_called_once_with(Path(self.binary))

    def test_every_dpapi_case_must_run_before_the_cross_process_probe(self):
        self.assertEqual(len(set(platforms.DPAPI_TESTS)), 4)
        for missing in platforms.DPAPI_TESTS:
            receipts = "\n".join(f"test {name} ... ok" for name in platforms.DPAPI_TESTS if name != missing)
            results = [self.artifact("ito_credentials"), receipts]
            with (self.subTest(missing=missing), patch.object(platforms, "exercise_trust"),
                  patch.object(subprocess, "check_output", side_effect=results),
                  patch.object(store_desktop, "check") as probe, patch("builtins.print") as log,
                  self.assertRaisesRegex(RuntimeError, missing)):
                platforms.run_fixture(self.target)
            probe.assert_not_called()
            log.assert_not_called()
