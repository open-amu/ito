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


WINDOWS = "x86_64-pc-windows-msvc"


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


class PlatformArchiveTests(unittest.TestCase):
    def test_every_target_builds_and_accounts_for_the_local_network_adapter(self):
        self.assertIn("ito_network_sys", platforms.LIBRARIES)
        for target in platforms.TARGETS:
            for command in ["clippy", "build"]:
                self.assertIn("ito-network-sys", platforms.cargo(command, target))

    def test_only_windows_requires_the_trust_bridge_in_the_tracker_build(self):
        with tempfile.TemporaryDirectory() as directory:
            for target in (WINDOWS, "x86_64-unknown-linux-gnu"):
                folder = Path(directory) / target
                folder.mkdir()

                def artifact(name):
                    path = folder / f"{name}.rlib"
                    path.write_bytes(b"archive")
                    return json.dumps({"reason": "compiler-artifact", "target": {"name": name},
                                       "filenames": [str(path)]})

                messages = [artifact(name) for name in platforms.LIBRARIES]
                if target == WINDOWS:
                    with self.assertRaisesRegex(RuntimeError, "not built"):
                        platforms.archive_sizes("\n".join(messages), target)
                    messages.append(artifact("ito_wintrust_sys"))
                sizes = platforms.archive_sizes("\n".join(messages), target)
                self.assertEqual("ito_wintrust_sys" in sizes, target == WINDOWS)
                if target != WINDOWS:
                    messages.append(artifact("ito_wintrust_sys"))
                    with self.assertRaisesRegex(RuntimeError, "unexpected Windows verifier"):
                        platforms.archive_sizes("\n".join(messages), target)


class PlatformTrustTests(unittest.TestCase):
    def setUp(self):
        binary = str(Path(__file__).resolve())
        self.artifact = json.dumps({"executable": binary, "target": {"name": "ito_tracker"}})
        self.success = f"test {platforms.TRUST_TEST} ... ok"
        self.control = f"test {platforms.TRUST_CONTROL} ... ok"
        self.arguments = (binary, "--exact", platforms.TRUST_TEST, "--test-threads=1", "--color=never")
        self.desktop = [*self.arguments[:3], platforms.TRUST_CONTROL, *self.arguments[3:]]
        self.bridge_binary = str(Path(platforms.__file__).resolve())
        self.bridge = json.dumps({"executable": self.bridge_binary, "target": {"name": "ito_wintrust_sys"}})
        self.proxy = "http::proxy::tests::loopback::tls::windows::proxy_uses_cache_only_trust_in_either_builder_order"
        self.cases = platforms.WINDOWS_TRUST_TESTS
        self.receipts = "\n".join(f"test {name} ... ok" for name in reversed(self.cases))

    def test_the_same_simulator_exercises_interface_observation_and_trust(self):
        target = "aarch64-apple-ios-sim"
        launch = Mock()
        with (patch.object(platforms, "exercise_trust") as trust,
              patch.object(platforms, "exercise_tests") as sample):
            platforms.exercise_simulator(target, launch)
        trust.assert_called_once_with(target, launch)
        sample.assert_called_once_with(
            target, "ito-network-sys", ("tests::the_simulator_reads_its_own_interface_table_twice",),
            simulator=launch,
        )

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
                platforms.exercise_trust("x86_64-unknown-linux-gnu")
            self.assertEqual(run.call_args.args[0], self.desktop)

    def test_unix_desktop_verifiers_require_both_controls_in_either_output_order(self):
        for target in ("x86_64-unknown-linux-gnu", "aarch64-apple-darwin"):
            result = self.control + "\r\n" + self.success + "\r\n"
            with (self.subTest(target=target), patch("builtins.print") as log,
                  patch.object(subprocess, "check_output", side_effect=[self.artifact, result]) as run):
                platforms.exercise_trust(target)
                self.assertEqual(run.call_args.args[0], self.desktop)
                self.assertEqual(log.call_count, 2)

    def test_windows_exercises_proxy_and_staple_in_their_own_binaries(self):
        tracker = "\r\n".join((self.control, f"test {self.proxy} ... ok", self.success))
        self.assertEqual(len(set(self.cases)), 4)
        outputs = [self.artifact, tracker, self.bridge, self.receipts]
        with (patch.object(subprocess, "check_output", side_effect=outputs) as run, patch("builtins.print")):
            platforms.exercise_trust(WINDOWS)
        build_tracker, tracker_run, build_sys, sys_run = run.call_args_list
        self.assertIn("ito-tracker", build_tracker.args[0])
        self.assertIn("ito-wintrust-sys", build_sys.args[0])
        self.assertEqual(tracker_run.args[0], [*self.desktop[:4], self.proxy, *self.desktop[4:]])
        self.assertEqual(sys_run.args[0], [self.bridge_binary, "--exact", *self.cases, *self.arguments[3:]])

    def test_windows_requires_one_success_per_case_from_each_binary(self):
        tracker = "\n".join((self.success, self.control, f"test {self.proxy} ... ok"))
        for name in (platforms.TRUST_TEST, platforms.TRUST_CONTROL, self.proxy, *self.cases):
            line = f"test {name} ... ok"
            for replacement in ("", f"test {name} ... ignored", f"{line}\n{line}"):
                outputs = [self.artifact, tracker.replace(line, replacement),
                           self.bridge, self.receipts.replace(line, replacement)]
                with (self.subTest(name=name, replacement=replacement), self.assertRaisesRegex(RuntimeError, name),
                      patch.object(subprocess, "check_output", side_effect=outputs), patch("builtins.print")):
                    platforms.exercise_trust(WINDOWS)


class WindowsStoreTests(unittest.TestCase):
    target = WINDOWS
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
