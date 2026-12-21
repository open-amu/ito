"""Prove feature and platform isolation before any native tool or network is used."""

import subprocess
import tempfile
import unittest
from pathlib import Path

from sources import BRIDGE, ROOT


class BuildBoundaryTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        scratch = tempfile.TemporaryDirectory()
        cls.addClassCleanup(scratch.cleanup)
        cls.root = Path(scratch.name)
        cls.build = cls.root / "build-script"
        subprocess.run(["rustc", "--edition=2024", str(ROOT / BRIDGE / "build.rs"),
                        "-o", str(cls.build)], check=True)
        # Allow the preflight to report a missing source. Any attempt to run
        # CMake, curl or Git directly crosses the build boundary.
        for tool in ("python3", "cmake", "curl", "git"):
            command = cls.root / tool
            command.write_text(f'#!/bin/sh\necho {tool} >> "$LOG"\nexit 1\n')
            command.chmod(0o755)

    def invoke(self, **env):
        log = self.root / self.id()
        log.write_text("")
        host = "x86_64-unknown-linux-gnu"
        environment = {
            "PATH": str(self.root), "LOG": str(log), "OUT_DIR": str(self.root / "out"),
            "HOST": host, "TARGET": host, "CARGO_CFG_TARGET_OS": "linux", "NUM_JOBS": "1",
        }
        result = subprocess.run([str(self.build)], cwd=self.root, capture_output=True,
                                text=True, env={**environment, **env})
        self.assertNotIn("rustc-link", result.stdout)
        self.assertFalse((self.root / "out").exists())
        return result, log.read_text().splitlines()

    def test_without_opt_in_the_build_never_looks_for_native_sources_or_tools(self):
        result, calls = self.invoke(ITO_LT_SANITIZER="address")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls, [])

    def test_unsupported_builds_fail_before_preparing_or_compiling_anything(self):
        for invalid in (dict(TARGET="aarch64-unknown-linux-gnu"), dict(CARGO_CFG_TARGET_OS="ios"),
                        dict(ITO_LT_SANITIZER="invalid"),
                        dict(CARGO_CFG_TARGET_OS="macos", ITO_LT_SANITIZER="undefined")):
            with self.subTest(invalid=invalid):
                result, calls = self.invoke(CARGO_FEATURE_NATIVE="1", **invalid)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(calls, [])

    def test_verification_failure_never_falls_back_to_installed_libraries_or_downloads(self):
        result, calls = self.invoke(CARGO_FEATURE_NATIVE="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("native sources unavailable", result.stderr)
        self.assertEqual(calls, ["python3"])


if __name__ == "__main__":
    unittest.main()
