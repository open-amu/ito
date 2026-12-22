"""A build or empty test selection cannot attest platform trust."""

import json
from pathlib import Path
import subprocess
import unittest
from unittest.mock import Mock, patch

import platforms


class PlatformTrustTests(unittest.TestCase):
    def setUp(self):
        binary = str(Path(__file__).resolve())
        self.artifact = json.dumps({"executable": binary, "target": {"name": "ito_tracker"}})
        self.success = f"test {platforms.TRUST_TEST} ... ok"
        self.arguments = (binary, "--exact", platforms.TRUST_TEST, "--test-threads=1")

    def test_the_simulator_executes_its_own_artifact(self):
        spawn = Mock(return_value=self.success)
        with patch.object(subprocess, "check_output", return_value=self.artifact) as build, patch("builtins.print"):
            platforms.exercise_trust("aarch64-apple-ios-sim", spawn)
        build.assert_called_once()
        self.assertIn("aarch64-apple-ios-sim", build.call_args.args[0])
        spawn.assert_called_once_with(*self.arguments)

    def test_a_missing_or_ignored_test_cannot_attest_a_desktop_run(self):
        for result in ("running 0 tests", self.success.replace("ok", "ignored"), "another test ... ok"):
            with (self.subTest(result=result), self.assertRaisesRegex(RuntimeError, "not exercised"),
                  patch.object(subprocess, "check_output", side_effect=[self.artifact, result]) as run):
                platforms.exercise_trust("x86_64-pc-windows-msvc")
            self.assertEqual(run.call_args.args[0], list(self.arguments))
