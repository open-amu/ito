"""Replay every mounted suite once. A failed sibling still has to finish before unmount."""

import os
import subprocess
import sys
from pathlib import Path
import threading
import unittest
from unittest.mock import patch

from check import run_rust_suites, rust_suites


COMMON = ["--locked", "--offline", "--target", "example-host", "--no-default-features",
          "--features", "native"]


class ReplayTests(unittest.TestCase):
    def exercise(self, *, platform="linux", mounted=True, sanitizer="", failure=None, ignored=None):
        suites = rust_suites(COMMON, mounted)
        profile, contracts = suites[2:]
        concurrent = platform == "linux" and (mounted or sanitizer == "address")
        both = threading.Barrier(2, timeout=5)
        finished = []
        audited = []

        def run(*args, env):
            suite = list(args[2:])
            if platform == "win32" and "libtorrent_peer" in suite:
                self.assertEqual(suite[-2:], ["--", "--test-threads=1"])
                suite = suite[:-2]
            self.assertEqual(args[:2], ("cargo", "test"))
            self.assertEqual(env["suite"], suite)
            if concurrent and suite in (profile, contracts):
                self.assertEqual(finished[:2], list(suites[:2]))
                both.wait()
            finished.append(suite)
            if suite == failure:
                raise subprocess.CalledProcessError(1, args)

        def capture(*args, env):
            suite = env["suite"]
            self.assertEqual(args, ("cargo", "test", *suite, "--", "--ignored", "--list"))
            self.assertIn(suite, finished)
            audited.append(suite)
            return "forbidden: test\n" if suite == ignored else ""

        with patch.dict(os.environ, ITO_LT_SANITIZER=sanitizer), \
                patch("check.sys.platform", platform), patch("check.run", side_effect=run), \
                patch("check.capture", side_effect=capture), \
                patch("check.suite_environment", side_effect=lambda suite: {"suite": suite}):
            if failure:
                with self.assertRaises(subprocess.CalledProcessError):
                    run_rust_suites(COMMON, mounted)
            elif ignored:
                with self.assertRaisesRegex(ValueError, "ignored native Rust test"):
                    run_rust_suites(COMMON, mounted)
            else:
                run_rust_suites(COMMON, mounted)
            self.assertCountEqual(finished, suites)
            self.assertCountEqual(audited, [suite for suite in suites if suite != failure])
            if not concurrent:
                self.assertEqual(finished, list(suites))
                self.assertEqual(audited, list(suites))

    def test_preparation_cannot_replace_an_execution(self):
        script = Path(__file__).with_name("check.py")
        for other in (["--release"], ["--mounted-data"], ["--sanitizer", "address"]):
            with self.subTest(other=other):
                result = subprocess.run([sys.executable, "-B", str(script), "--prepare-replay", *other],
                                        text=True, capture_output=True)
                self.assertEqual(result.returncode, 2)
                self.assertIn("separate debug build", result.stderr)

    def test_preparation_builds_the_exact_mounted_targets_without_running_them(self):
        import check
        with patch.object(check, "prepare", return_value="example-host") as prepare, \
                patch.object(check, "run") as run:
            check.prepare_replay()
        prepare.assert_called_once_with(False, "")
        self.assertEqual([call.args for call in run.call_args_list],
                         [("cargo", "test", *suite, "--no-run") for suite in rust_suites(COMMON, True)])

    def test_ordinary_builds_overlap_only_on_linux_replay(self):
        self.exercise()
        for platform in ("linux", "darwin", "win32"):
            self.exercise(platform=platform, mounted=False)
        self.exercise(platform="darwin")

    def test_linux_address_joins_both_full_suites_and_audits_before_teardown(self):
        self.exercise(mounted=False, sanitizer="address")
        for suite in rust_suites(COMMON, False)[2:]:
            with self.subTest(suite=suite):
                self.exercise(mounted=False, sanitizer="address", failure=suite)
                self.exercise(mounted=False, sanitizer="address", ignored=suite)
        for platform in ("darwin", "win32"):
            self.exercise(platform=platform, mounted=False, sanitizer="address")
        self.exercise(mounted=False, sanitizer="undefined")

    def test_either_failure_or_ignored_case_fails_after_both_groups_finish(self):
        for suite in rust_suites(COMMON, True)[2:]:
            with self.subTest(suite=suite):
                self.exercise(failure=suite)
                self.exercise(ignored=suite)
