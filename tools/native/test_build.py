"""Prove feature and platform isolation before any native tool or network is used."""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from sources import BRIDGE, ROOT


EXE = ".exe" if os.name == "nt" else ""
MSVC = "x86_64-pc-windows-msvc"


class BuildBoundaryTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        scratch = tempfile.TemporaryDirectory()
        cls.addClassCleanup(scratch.cleanup)
        cls.root = Path(scratch.name)
        cls.build = cls.root / ("build-script" + EXE)
        cls.python = cls.root / ("selected python" + EXE)
        fixture = cls.root / ("python3" + EXE)
        for source, binary in ((ROOT / BRIDGE / "build.rs", cls.build),
                               (Path(__file__).with_name("build_fixture.rs"), fixture)):
            subprocess.run(["rustc", "--edition=2024", str(source), "-o", str(binary)], check=True)
        # Native executables also allow Windows to resolve a bare tool name.
        # The selected interpreter must be distinguishable from PATH's python3.
        for name in ("cmake" + EXE, "curl" + EXE, "git" + EXE, "cl.exe", cls.python.name):
            shutil.copy(fixture, cls.root / name)

    def invoke(self, *, allow_build=False, **env):
        log = self.root / "commands"
        log.write_text("")
        host = "x86_64-unknown-linux-gnu"
        environment = {
            "PATH": str(self.root), "LOG": str(log), "OUT_DIR": str(self.root / "out"),
            "HOST": host, "TARGET": host, "CARGO_CFG_TARGET_OS": "linux", "NUM_JOBS": "1",
        }
        if os.name == "nt":
            environment["SystemRoot"] = os.environ["SystemRoot"]
        if allow_build:
            environment["ALLOW_BUILD"] = "1"
        result = subprocess.run([str(self.build)], cwd=self.root, capture_output=True,
                                encoding="utf-8", env={**environment, **env})
        if not allow_build:
            self.assertNotIn("rustc-link", result.stdout)
            self.assertFalse((self.root / "out").exists())
        return result, log.read_text(encoding="utf-8").splitlines()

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
        windows = dict(CARGO_CFG_TARGET_OS="windows", HOST=MSVC, TARGET=MSVC,
                       PYTHON3=str(self.python), INCLUDE="include", LIB="lib")
        for env, interpreter in (({}, "python3"), (windows, "selected python")):
            with self.subTest(interpreter=interpreter):
                result, calls = self.invoke(CARGO_FEATURE_NATIVE="1", **env)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("native sources unavailable", result.stderr)
                self.assertEqual(calls, [interpreter])

    def test_windows_rejects_wrong_host_interpreter_crt_and_sanitizer_before_build(self):
        base = dict(CARGO_FEATURE_NATIVE="1", CARGO_CFG_TARGET_OS="windows",
                    HOST=MSVC, TARGET=MSVC, PYTHON3=str(self.python))
        for invalid, message in [
            (dict(TARGET="x86_64-pc-windows-gnu"), "host build"),
            (dict(HOST="aarch64-pc-windows-msvc"), "host build"),
            (dict(PYTHON3=""), "absolute"),
            (dict(PYTHON3="python3"), "absolute"),
            (dict(PYTHON3=self.python.name), "absolute"),
            (dict(PYTHON3=str(self.root / "absent")), "absolute"),
            (dict(PYTHON3=str(self.root)), "absolute"),
            (dict(CARGO_CFG_TARGET_FEATURE="sse2,crt-static"), "dynamic CRT"),
            (dict(ITO_LT_SANITIZER="undefined"), "unsupported native sanitizer"),
            (dict(INCLUDE="include"), "developer shell"),
            (dict(LIB="lib"), "developer shell"),
            (dict(INCLUDE="include", LIB="lib", PATH=str(self.root / "absent")), "developer shell"),
            ({}, "developer shell"),
        ]:
            with self.subTest(invalid=invalid):
                result, calls = self.invoke(**{**base, **invalid})
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
                self.assertEqual(calls, [])

    def test_native_build_tracks_both_dht_projections(self):
        _, _, lines = self.configure(ITO_LT_SANITIZER="")
        for name in ("dht_source.py", "dht_transactions.py"):
            self.assertIn(f"cargo::rerun-if-changed=../../tools/native/{name}", lines)

    def test_native_build_tracks_both_compiler_selections_even_when_unset(self):
        result, _ = self.invoke(CARGO_FEATURE_NATIVE="1")
        self.assertIn("cargo::rerun-if-changed=../../tools/native/asio_source.py", result.stdout.splitlines())
        for name in ("CC", "CXX"):
            self.assertIn(f"cargo::rerun-if-env-changed={name}", result.stdout.splitlines())

    def configure(self, **env):
        result, calls = self.invoke(allow_build=True, CARGO_FEATURE_NATIVE="1", **env)
        self.assertEqual(result.returncode, 0, result.stderr)
        windows = env.get("CARGO_CFG_TARGET_OS") == "windows"
        interpreter = "selected python" if windows else "python3"
        self.assertEqual(calls[:4], [interpreter, "-B", "../../tools/native/verify.py", "cmake"])
        args = calls[4:]
        cache = Path(args[args.index("-B") + 1])
        self.assertTrue(cache.is_relative_to(self.root / "out"))
        self.assertEqual(args[args.index("cmake"):],
                         ["cmake", "--build", str(cache), "--target", "ito_lt", "--parallel", "1"])
        self.assertIn(f"cargo::rustc-link-search=native={cache / 'lib'}", result.stdout.splitlines())
        self.assertEqual(args[args.index("-G") + 1], "Ninja" if windows else "Unix Makefiles")
        self.assertIn("-DCMAKE_BUILD_TYPE=Release", args)
        self.assertIn(f"-DITO_SANITIZER={env['ITO_LT_SANITIZER']}", args)
        return cache, args, result.stdout.splitlines()

    def test_generated_header_set_cannot_reuse_a_different_build_tree(self):
        # A checkout that needs fewer headers must not encounter files
        # left by an earlier build, or silently accept unlisted headers.
        with tempfile.TemporaryDirectory(dir=self.root) as folder:
            root = Path(folder)
            bridge = root / "native/ito-lt-sys"
            shutil.copytree(ROOT / BRIDGE / "build", bridge / "build")
            shutil.copy(ROOT / BRIDGE / "build.rs", bridge)
            inputs = root / "tools/native"
            inputs.mkdir(parents=True)
            self.build = root / ("overlay-build" + EXE)
            caches = []
            for version in ("first", "expanded", "first"):
                (inputs / "handshake_source.py").write_text(version)
                subprocess.run(["rustc", "--edition=2024", str(bridge / "build.rs"),
                                "-o", str(self.build)], check=True)
                caches.append(self.configure(ITO_LT_SANITIZER="")[0])
            self.assertNotEqual(caches[0], caches[1])
            self.assertEqual(caches[0], caches[2])

    def test_switching_either_compiler_isolates_the_cache_and_switching_back_reuses_it(self):
        def configure(**compilers):
            cache, _, _ = self.configure(ITO_LT_SANITIZER="address", **compilers)
            return cache

        default = configure()
        gcc = configure(CC="gcc", CXX="g++")
        new_c = configure(CC="clang", CXX="g++")
        new_cxx = configure(CC="gcc", CXX="/opt/my compiler/clang++")
        self.assertEqual(len({default, gcc, new_c, new_cxx}), 4)
        self.assertEqual(configure(CC="gcc", CXX="g++"), gcc)
        self.assertEqual(configure(), default)

    def test_apple_devices_and_simulators_use_separate_caches_and_explicit_sdks(self):
        caches = set()
        for target, sdk in (("aarch64-apple-ios", "iphoneos"),
                            ("aarch64-apple-ios-sim", "iphonesimulator")):
            cache, args, links = self.configure(HOST="aarch64-apple-darwin", TARGET=target,
                                              CARGO_CFG_TARGET_OS="ios", ITO_LT_SANITIZER="")
            self.assertIn("-DCMAKE_SYSTEM_NAME=iOS", args)
            self.assertIn("-DCMAKE_OSX_SYSROOT=" + sdk, args)
            self.assertIn("-DCMAKE_OSX_ARCHITECTURES=arm64", args)
            self.assertIn("-DCMAKE_OSX_DEPLOYMENT_TARGET=15.0", args)
            self.assertIn("cargo::rustc-link-lib=dylib=c++", links)
            self.assertNotIn("cargo::rustc-link-lib=dylib=stdc++", links)
            caches.add(cache)
        self.assertEqual(len(caches), 2)

    def test_invalid_apple_deployment_values_fail_before_configuration(self):
        for value in ("", "14.9", "15..0", "15.0;arg", "15.0.1.5"):
            result, calls = self.invoke(HOST="aarch64-apple-darwin", TARGET="aarch64-apple-ios",
                                        CARGO_CFG_TARGET_OS="ios", CARGO_FEATURE_NATIVE="1",
                                        IPHONEOS_DEPLOYMENT_TARGET=value)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(calls, [])

    def test_android_requires_the_selected_ndk_api_and_libcxx(self):
        ndk = self.root / "selected ndk"
        toolchain = ndk / "build/cmake/android.toolchain.cmake"
        toolchain.parent.mkdir(parents=True)
        toolchain.touch()
        (ndk / "source.properties").write_text("Pkg.Revision = 27.2.12479018\n")
        env = dict(TARGET="aarch64-linux-android", CARGO_CFG_TARGET_OS="android",
                   ITO_LT_SANITIZER="")
        cache, args, links = self.configure(ANDROID_NDK_HOME=str(ndk), **env)
        self.assertIn("-DCMAKE_TOOLCHAIN_FILE=" + str(toolchain), args)
        self.assertIn("-DANDROID_ABI=arm64-v8a", args)
        self.assertIn("-DANDROID_PLATFORM=android-24", args)
        self.assertIn("-DANDROID_STL=c++_static", args)
        libraries = ndk / "toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib/aarch64-linux-android"
        search = "cargo::rustc-link-search=native="
        self.assertLess(links.index(search + str(libraries / "24")), links.index(search + str(libraries)))
        self.assertIn("cargo::rustc-link-lib=static=c++_static", links)
        self.assertNotIn("cargo::rustc-link-lib=dylib=stdc++", links)
        self.assertNotEqual(cache, self.configure(ITO_LT_SANITIZER="")[0])
        (ndk / "source.properties").write_text("Pkg.Revision = 20.1\n")
        for selected in ("", "relative", str(ndk)):
            result, calls = self.invoke(CARGO_FEATURE_NATIVE="1", ANDROID_NDK_HOME=selected, **env)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(calls, [])

    def test_other_cross_targets_still_fail_before_invoking_tools(self):
        for target, family in (("aarch64-apple-ios", "ios"), ("x86_64-apple-ios", "ios"),
                               ("aarch64-apple-ios-sim", "android"),
                               ("armv7-linux-androideabi", "android")):
            result, calls = self.invoke(CARGO_FEATURE_NATIVE="1", TARGET=target,
                                        CARGO_CFG_TARGET_OS=family)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(calls, [])

    def test_windows_uses_the_selected_python_ninja_and_dynamic_crt_with_and_without_asan(self):
        environment = dict(CARGO_CFG_TARGET_OS="windows", HOST=MSVC, TARGET=MSVC,
                           PYTHON3=str(self.python), INCLUDE="include", LIB="lib",
                           CL="/MT", _CL_="/MDd", LINK="/DEBUG", _LINK_="/DEBUG")
        for sanitizer, family in (("", "plain"), ("address", "asan")):
            with self.subTest(sanitizer=sanitizer):
                cache, args, lines = self.configure(ITO_LT_SANITIZER=sanitizer, **environment)
                self.assertEqual(cache.parent, self.root / "out" / "cmake" / family)
                self.assertIn("cargo::rerun-if-changed=../../tools/native/asio_source.py", lines)
                self.assertCountEqual(
                    [arg for arg in args if arg.startswith(("-DPython3_", "-DCMAKE_MSVC_"))],
                    [f"-DPython3_EXECUTABLE:FILEPATH={self.python}",
                     "-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL",
                     "-DCMAKE_MSVC_DEBUG_INFORMATION_FORMAT=Embedded"],
                )
                for language in ("C", "CXX"):
                    self.assertIn(f"-DCMAKE_{language}_COMPILER=cl.exe", args)
                for name in ("PYTHON3", "INCLUDE", "LIB", "VCToolsVersion", "WindowsSDKVersion"):
                    self.assertIn(f"cargo::rerun-if-env-changed={name}", lines)
                expected = {"static=ito_lt", "static=torrent-rasterbar"}
                expected.update("dylib=" + lib for lib in
                                ("bcrypt", "mswsock", "ws2_32", "iphlpapi", "crypt32", "advapi32"))
                if sanitizer:
                    expected.update({"dylib=dbghelp", "dylib=clang_rt.asan_dynamic-x86_64",
                                     "static:-bundle=clang_rt.asan_dynamic_runtime_thunk-x86_64"})
                prefix = "cargo::rustc-link-lib="
                self.assertCountEqual([line[len(prefix):] for line in lines if line.startswith(prefix)],
                                      expected)


if __name__ == "__main__":
    unittest.main()
