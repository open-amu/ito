"""A slow first installation must still exercise both probes on the same simulator."""

from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import store_ios


class SimulatorInstallTests(unittest.TestCase):
    def run_probe(self, install_seconds, reject=False):
        with tempfile.TemporaryDirectory() as folder:
            documents = Path(folder) / "Documents"
            documents.mkdir()
            self.steps = []

            def command(argv, *, check, **options):
                self.assertTrue(check)
                if argv[0] == "codesign":
                    return subprocess.CompletedProcess(argv, 0)
                self.assertEqual(argv[:2], ["xcrun", "simctl"])
                operation = argv[2]
                self.assertIn("device", argv)
                self.steps.append(operation)
                if operation == "install":
                    if reject:
                        raise subprocess.CalledProcessError(1, argv)
                    if install_seconds > options["timeout"]:
                        raise subprocess.TimeoutExpired(argv, options["timeout"])
                if operation == "launch":
                    role = options["env"]["SIMCTL_CHILD_ITO_ISOLATED_STORE_TEST"]
                    self.steps.append(role)
                    (documents / {"provision": "ready", "verify": "verified"}[role]).touch()
                result = folder if operation == "get_app_container" else ""
                return subprocess.CompletedProcess(argv, 0, result)

            with (patch.object(store_ios, "create", return_value="device"),
                  patch.object(subprocess, "run", side_effect=command), patch("builtins.print")):
                store_ios.check(Path(__file__), lambda spawn: spawn("trust"))

    def test_a_slow_first_install_still_runs_both_keychain_phases_and_tls(self):
        self.run_probe(120)
        self.assertEqual(self.steps, [
            "boot", "bootstatus", "install", "get_app_container", "launch", "provision",
            "terminate", "launch", "verify", "spawn", "shutdown", "delete",
        ])

    def test_a_timed_out_or_rejected_install_fails_and_disposes_the_device_once(self):
        for duration, rejected, failure in [(241, False, subprocess.TimeoutExpired),
                                            (1, True, subprocess.CalledProcessError)]:
            with self.subTest(failure=failure):
                with self.assertRaises(failure):
                    self.run_probe(duration, rejected)
                self.assertEqual(self.steps, ["boot", "bootstatus", "install", "shutdown", "delete"])
