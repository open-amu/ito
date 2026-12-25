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
        self.assertNotIn("rerun-if-env-changed", result.stdout)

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

    def test_windows_rejects_wrong_host_interpreter_crt_and_sanitizer_before_build(self):
        windows = "x86_64-pc-windows-msvc"
        base = dict(CARGO_FEATURE_NATIVE="1", CARGO_CFG_TARGET_OS="windows",
                    HOST=windows, TARGET=windows, PYTHON3=str(self.root / "python3"))
        for invalid, message in [
            (dict(TARGET="x86_64-pc-windows-gnu"), "host build"),
            (dict(HOST="aarch64-pc-windows-msvc"), "host build"),
            (dict(PYTHON3="python3"), "absolute"),
            (dict(PYTHON3=str(self.root / "absent")), "absolute"),
            (dict(CARGO_CFG_TARGET_FEATURE="sse2,crt-static"), "dynamic CRT"),
            (dict(ITO_LT_SANITIZER="undefined"), "unsupported native sanitizer"),
            ({}, "developer shell"),
        ]:
            with self.subTest(invalid=invalid):
                result, calls = self.invoke(**{**base, **invalid})
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
                self.assertEqual(calls, [])

    def test_native_build_tracks_both_compiler_selections_even_when_unset(self):
        result, _ = self.invoke(CARGO_FEATURE_NATIVE="1")
        for name in ("CC", "CXX"):
            self.assertIn(f"cargo::rerun-if-env-changed={name}", result.stdout.splitlines())

    def test_switching_either_compiler_isolates_the_cache_and_switching_back_reuses_it(self):
        # Record configure and build arguments without requiring CMake in the core job.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            log = root / "arguments"
            for tool, body in (("python3", "exit 0"), ("cmake", 'printf "%s\\n" "$@" >> "$LOG"')):
                (root / tool).write_text(f"#!/bin/sh\n{body}\n")
                (root / tool).chmod(0o755)
            host = "x86_64-unknown-linux-gnu"
            environment = {
                "PATH": tmp, "LOG": str(log), "OUT_DIR": str(root / "out"), "NUM_JOBS": "1",
                "HOST": host, "TARGET": host, "CARGO_CFG_TARGET_OS": "linux",
                "CARGO_FEATURE_NATIVE": "1", "ITO_LT_SANITIZER": "address",
            }

            def configure(**compilers):
                log.write_text("")
                result = subprocess.run([str(self.build)], cwd=root, text=True, capture_output=True,
                                        env={**environment, **compilers})
                self.assertEqual(result.returncode, 0, result.stderr)
                args = log.read_text().splitlines()
                cache = Path(args[args.index("-B") + 1])
                self.assertTrue(cache.is_relative_to(root / "out"))
                self.assertEqual(str(cache), args[args.index("--build") + 1])
                self.assertIn(f"cargo::rustc-link-search=native={cache}/lib", result.stdout)
                return cache

            default = configure()
            gcc = configure(CC="gcc", CXX="g++")
            new_c = configure(CC="clang", CXX="g++")
            new_cxx = configure(CC="gcc", CXX="/opt/my compiler/clang++")
            self.assertEqual(len({default, gcc, new_c, new_cxx}), 4)
            self.assertEqual(configure(CC="gcc", CXX="g++"), gcc)
            self.assertEqual(configure(), default)


if __name__ == "__main__":
    unittest.main()
