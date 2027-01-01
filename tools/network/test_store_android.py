"""Transient emulator startup must not select a different device or retry a write."""

import os
from pathlib import Path
import subprocess
import tempfile
import time
import unittest
from unittest.mock import patch

import store_android


class AndroidStoreTests(unittest.TestCase):
    def test_the_emulator_uses_the_prepared_sdk_even_without_command_line_tools_on_path(self):
        with tempfile.TemporaryDirectory(prefix="android sdk ") as directory:
            sdk = Path(directory)
            env = {"GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "github-hosted",
                   "ANDROID_HOME": directory, "PATH": ""}
            with (patch.dict(os.environ, env), patch.object(store_android, "package"),
                  patch.object(store_android, "run") as command,
                  patch.object(subprocess, "Popen"), patch.object(store_android, "exercise") as exercise):
                store_android.check()
            command.assert_called_once()
            manager, *args = command.call_args.args
            self.assertEqual(Path(manager), sdk / "cmdline-tools/latest/bin/avdmanager")
            self.assertEqual(args[:2], ["create", "avd"])
            self.assertEqual(args[args.index("-k") + 1], store_android.IMAGE)
            adb, _, name = exercise.call_args.args
            self.assertEqual(adb[0], sdk / "platform-tools/adb")
            self.assertEqual(args[args.index("-n") + 1], name)

    def test_boot_can_lose_the_transport_before_provisioning(self):
        operations = []
        states = iter([subprocess.CalledProcessError(1, "getprop", stderr=b"device offline"),
                       subprocess.TimeoutExpired("getprop", 5), b"0", b"1\n"])

        def adb(command, **_):
            if "getprop" in command:
                value = next(states)
                if isinstance(value, Exception):
                    raise value
                return subprocess.CompletedProcess(command, 0, value)
            if "emu" in command:
                return subprocess.CompletedProcess(command, 0, "fresh\nOK\n")
            if "run-as" in command:
                return subprocess.CompletedProcess(command, 0, b"\x01")
            if "instrument" in command:
                self.assertEqual(command[-1], store_android.PROBE)
                operations.append(command[-2])
                return subprocess.CompletedProcess(command, 0, b"INSTRUMENTATION_CODE: -1\n")
            if "install" in command or "am" in command:
                operations.append(command[-1])
            return subprocess.CompletedProcess(command, 0, b"")

        with patch.object(subprocess, "run", side_effect=adb), patch.object(store_android.time, "sleep"):
            store_android.exercise(["adb"], "fixture.apk", "fresh")
        self.assertEqual(operations, ["fixture.apk", "provision", store_android.APP,
                                      "verify", store_android.APP])

    def test_a_malformed_receipt_stops_the_app_without_replaying_provisioning(self):
        for receipt in (b"1", b"\x00", b"\x01\x01"):
            operations = []

            def adb(command, **_):
                if "emu" in command:
                    return subprocess.CompletedProcess(command, 0, "fresh\nOK\n")
                if "am" in command:
                    operations.append(command[command.index("am") + 1])
                if "instrument" in command:
                    return subprocess.CompletedProcess(command, 0, b"INSTRUMENTATION_CODE: -1\n")
                return subprocess.CompletedProcess(command, 0, receipt)

            with (self.subTest(receipt=receipt), patch.object(store_android, "await_boot"),
                  patch.object(subprocess, "run", side_effect=adb)):
                with self.assertRaisesRegex(RuntimeError, "invalid receipt.*provision"):
                    store_android.exercise(["adb"], "fixture.apk", "fresh")
                self.assertEqual(operations, ["instrument", "force-stop"])

    def test_a_missing_or_empty_marker_can_finish_without_another_activity_start(self):
        command = ["adb", "shell", "run-as", store_android.APP, "cat", "files/verified"]
        replies = [subprocess.CompletedProcess(command, code, data)
                   for code, data in [(1, b""), (0, b""), (0, b"\x01")]]
        with (patch.object(subprocess, "run", side_effect=replies) as adb,
              patch.object(store_android.time, "sleep")):
            store_android.await_receipt(["adb"], "verify", "verified", time.monotonic() + 30)
        self.assertEqual([call.args[0] for call in adb.call_args_list], [command] * 3)

    def test_a_launch_acknowledgement_cannot_prove_the_probe_ran(self):
        for status in (b"Status: ok\nLaunchState: UNKNOWN (0)\n", b"INSTRUMENTATION_CODE: 0\n",
                       b"INSTRUMENTATION_CODE: -1\nINSTRUMENTATION_CODE: -1\n",
                       b"INSTRUMENTATION_FAILED: broken\nINSTRUMENTATION_CODE: -1\n"):
            operations = []

            def adb(command, **_):
                if "emu" in command:
                    return subprocess.CompletedProcess(command, 0, "fresh\nOK\n")
                if "am" in command:
                    operations.append(command[command.index("am") + 1])
                    return subprocess.CompletedProcess(command, 0, status)
                return subprocess.CompletedProcess(command, 0, b"\x01")

            with (self.subTest(status=status), patch.object(store_android, "await_boot"),
                  patch.object(subprocess, "run", side_effect=adb)):
                with self.assertRaisesRegex(RuntimeError, "execution failed at provision"):
                    store_android.exercise(["adb"], "fixture.apk", "fresh")
                self.assertEqual(operations, ["instrument", "force-stop"])

    def test_an_unrelated_instance_never_receives_the_application(self):
        for name in ("other\nOK\n", ""):
            with (self.subTest(name=name), patch.object(subprocess, "run") as adb,
                  self.assertRaisesRegex(RuntimeError, "unrelated")):
                adb.side_effect = [subprocess.CompletedProcess([], 0, b"1"), subprocess.CompletedProcess([], 0, name)]
                store_android.exercise(["adb"], "fixture.apk", "fresh")
            self.assertFalse(any("install" in call.args[0] for call in adb.call_args_list))

    def test_unreachable_devices_exhaust_one_startup_deadline(self):
        with (patch.object(store_android.time, "monotonic", side_effect=[0, 0, 181]),
              patch.object(store_android.time, "sleep"), patch.object(subprocess, "run") as adb,
              self.assertRaisesRegex(RuntimeError, "failed to boot")):
            adb.side_effect = subprocess.CalledProcessError(1, "getprop")
            store_android.exercise(["adb"], "fixture.apk", "fresh")
        self.assertEqual(adb.call_count, 1)
