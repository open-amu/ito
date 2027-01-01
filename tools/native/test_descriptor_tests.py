"""The real descriptor limits cannot silently change another suite's instrumentation."""

import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from check import rust_suites
from descriptor_tests import ROOT, START_CASES, START_TEST, startup_binary, suite_environment

COMMON = ["--locked", "--offline", "--target", "linux-host", "--no-default-features", "--features", "native"]


class DescriptorTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        variables = patch.dict(os.environ, {
            START_TEST: "untrusted", "CARGO_TARGET_DIR": str(self.root / "undefined"),
            "ITO_LT_SANITIZER": "undefined", "UBSAN_OPTIONS": "halt_on_error=1",
        })
        variables.start()
        self.addCleanup(variables.stop)
        self.profile = self.root / "plain/linux-host/release"
        self.binary = self.profile / "deps/ito_profile-test"
        self.listing = [f"coordinator::tests::root::descriptors::{case}: test" for case in START_CASES]

    @patch("descriptor_tests.subprocess.check_output")
    def test_other_modes_and_packages_discard_an_inherited_binary_without_a_second_build(self, output):
        packages = rust_suites(COMMON, False)
        for platform, sanitizer, suite in [
            ("linux", "", packages[2]), ("linux", "address", packages[2]),
            ("darwin", "undefined", packages[2]), ("win32", "undefined", packages[2]),
            *(("linux", "undefined", packages[i]) for i in (0, 1, 3)),
        ]:
            with self.subTest(platform=platform, sanitizer=sanitizer, suite=suite), \
                    patch("descriptor_tests.sys.platform", platform), \
                    patch.dict(os.environ, ITO_LT_SANITIZER=sanitizer):
                env = suite_environment(suite)
                self.assertNotIn(START_TEST, env)
                self.assertEqual(env["ITO_LT_SANITIZER"], sanitizer)
        output.assert_not_called()

    @patch("descriptor_tests.sys.platform", "linux")
    @patch("descriptor_tests.subprocess.check_output")
    def test_only_the_startup_binary_is_plain_and_each_case_must_be_registered_once(self, output):
        suite = rust_suites([*COMMON, "--release"], True)[2]
        with patch("descriptor_tests.startup_binary", return_value=self.binary) as audit, \
                patch("builtins.print") as announce:
            output.side_effect = ["{}", "\n".join(self.listing)]
            env = suite_environment(suite)
            audit.assert_called_once_with([{}], self.profile)
            build, listing = output.call_args_list
            self.assertEqual(build.args[0], ["cargo", "test", *COMMON, "--release", "-p", "ito-profile",
                                             "--lib", "--no-run", "--message-format=json-render-diagnostics"])
            self.assertEqual(listing.args[0], [str(self.binary), "--list"])
            plain = build.kwargs["env"]
            self.assertEqual(plain["CARGO_TARGET_DIR"], str(self.root / "plain"))
            self.assertEqual(plain["ITO_LT_SANITIZER"], "")
            self.assertNotIn(START_TEST, plain)
            self.assertEqual(env, {**os.environ, START_TEST: str(self.binary)})
            self.assertEqual(os.environ[START_TEST], "untrusted")
            self.assertEqual(START_CASES, (
                "a_granted_start_without_descriptors_recovers_its_selection_and_releases",
                "eight_starts_near_the_descriptor_limit_keep_their_choices_and_release",
                "a_pause_at_first_completion_survives_startup_descriptor_exhaustion",
            ))
            self.assertEqual([message.args[0].split("::")[-1] for message in announce.call_args_list],
                             list(START_CASES))
            for index, row in enumerate(self.listing):
                invalid = self.listing[:index] + self.listing[index + 1:]
                for variant in (invalid, self.listing + [row], self.listing * 2):
                    output.side_effect = ["{}", "\n".join(variant)]
                    with self.assertRaisesRegex(ValueError, "startup test"):
                        suite_environment(suite)

    @patch("descriptor_tests.sys.platform", "linux")
    @patch("descriptor_tests.audit_compilation")
    def test_the_plain_child_must_be_this_profiles_unit_test_with_an_audited_bridge(self, audit):
        self.binary.parent.mkdir(parents=True)
        self.binary.touch()
        build = self.profile / "build/bridge/out/cmake/plain"
        (build / "lib").mkdir(parents=True)
        test = {
            "reason": "compiler-artifact", "profile": {"test": True}, "features": ["native"],
            "target": {"name": "ito_profile", "kind": ["lib"],
                       "src_path": str(ROOT / "crates/ito-profile/src/lib.rs")},
            "executable": str(self.binary),
        }
        bridge = {
            "reason": "compiler-artifact", "package_id": "bridge", "features": ["native"],
            "target": {"name": "ito_lt_sys", "kind": ["lib"]},
        }
        script = {
            "reason": "build-script-executed", "package_id": "bridge",
            "linked_libs": ["static=ito_lt", "static=torrent-rasterbar"],
            "linked_paths": [f"native={build}/lib"], "out_dir": str(build.parent.parent),
        }
        messages = [test, bridge, script]
        self.assertEqual(startup_binary(messages, self.profile), self.binary)
        audit.assert_called_once_with(build, "", messages)
        for invalid in ([*messages, test], [*messages, bridge], [test, bridge], [test, script],
                        [test, dict(bridge, features=[]), script],
                        [dict(test, features=["default", "native"]), bridge, script],
                        [dict(test, profile={"test": False}), bridge, script],
                        [dict(test, executable=str(self.root)), bridge, script]):
            with self.assertRaises(ValueError):
                startup_binary(invalid, self.profile)
        audit.assert_called_once()
