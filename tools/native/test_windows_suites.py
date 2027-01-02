"""Exercise both Windows workers through the CLI without starting a compiler."""

import contextlib
import io
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import check


HOST = "x86_64-pc-windows-msvc"
FLAGS = ("--locked", "--offline", "--target", HOST, "--no-default-features")
NATIVE = (*FLAGS, "--features", "native", "--release")
MANIFEST = ("--manifest-path", "tests/Cargo.toml")
CONTRACTS = (*MANIFEST, "--test", "libtorrent", "--test", "libtorrent_peer")
REPORT = "--message-format=json-render-diagnostics"
PACKAGES = ("ito-lt-sys", "ito-libtorrent", "ito-profile")


class WindowsSuites(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.build = self.root / "bridge"
        self.peer = self.build / "probe"
        self.peer.mkdir(parents=True)
        for name in ("seed", "client", "address"):
            (self.peer / f"probe_{name}.exe").touch()

    def products(self, package, targets):
        """Use different bridge bundles for the two Cargo workspaces."""
        def artifact(kind, name):
            return {"reason": "compiler-artifact", "target": {"kind": [kind], "name": name},
                    "package_id": package, "features": ["native"]}

        bundle = self.root / f"{package}.rlib"
        bundle.touch()
        products = [dict(artifact("lib", "ito_lt_sys"), filenames=[str(bundle)])]
        for name in targets:
            exe = self.root / f"{name}.exe"
            exe.touch()
            products.append(dict(artifact("example" if name == "abi" else "test", name),
                                 executable=str(exe)))
        return "\n".join(map(json.dumps, products))

    def invoke(self, *args, platform="win32", fail=None, ignored=None):
        calls = []
        self.fixture = None

        def record(command, *, env=None, **options):
            command = tuple(command)
            calls.append(command)
            if "--no-run" in command:
                self.fixture = Path(os.environ["ITO_WITHOUT_DRIVER"])
                self.assertTrue(self.fixture.is_file())
            if command == fail:
                raise subprocess.CalledProcessError(1, command)
            if command[0] == "rustc":
                return f"host: {HOST}\n"
            if "--show-only=json-v1" in command:
                names = {f"managed_{x}_contract": x for x in ("disk", "torrent", "transport")}
                names["windows_ipv6_protection"] = "ipv6_protection"
                return json.dumps({"tests": [
                    {"name": k, "command": [str(self.build / f"tests/native/ito_lt_{v}.exe")]}
                    for k, v in names.items()]})
            if "restart_fixture" in command:
                binary = Path(os.environ["CARGO_TARGET_DIR"]) / HOST / "release" / (
                    "restart_fixture.exe" if os.name == "nt" else "restart_fixture")
                binary.parent.mkdir(parents=True, exist_ok=True)
                binary.touch()
                return json.dumps({"reason": "compiler-artifact", "features": [],
                                   "target": {"kind": ["bin"], "name": "restart_fixture"},
                                   "executable": str(binary)})
            if REPORT in command:
                if "--no-run" in command:
                    return self.products("contracts", ("libtorrent", "libtorrent_peer"))
                return self.products("bridge", ("abi",))
            if "metadata" in command:
                return json.dumps({"packages": [{"name": "ito-profile", "targets": [
                    {"kind": ["example"], "name": name} for name in ("one", "two")]}]})
            if "libtorrent_peer" in command:
                self.assertTrue(self.fixture.is_file())
                self.assertEqual(env["ITO_WITHOUT_DRIVER"], str(self.fixture))
                for name in ("seed", "address"):
                    self.assertEqual(env[f"ITO_LT_{name.upper()}"], str(self.peer / f"probe_{name}.exe"))
            if "--ignored" in command:
                return "left_over: test\n" if ignored in command else ""
            self.assertTrue(options["check"])

        def audit(build, sanitizer, messages):
            self.assertEqual(build, self.root / messages[0]["package_id"])
            calls.append(("audit", build.name, sanitizer))

        def archive(messages, package_id, *, sanitizer):
            self.assertEqual(messages[0]["package_id"], package_id)
            return self.root / package_id

        script = check.__file__
        with patch.object(sys, "argv", [script, *args]), patch.object(sys, "platform", platform), \
                patch.dict(os.environ, CARGO_BUILD_JOBS="4"), patch("sources.ROOT", self.root), \
                patch("verify.verify", lambda: calls.append(("pins",))), \
                patch("windows_build.configure", lambda *a: calls.append(("configure", *a))), \
                patch("asio_build.check_dependencies",
                      lambda path, probes: calls.append(("includes", path, probes))), \
                patch("provenance.archive", archive), patch("compilation.audit", audit), \
                patch("subprocess.run", record), patch("subprocess.check_output", record):
            try:
                runpy.run_path(script, run_name="__main__")
            finally:
                if self.fixture:
                    self.assertFalse(self.fixture.exists())
        return calls

    def commands(self, sanitizer=""):
        linkage = (sys.executable, "-B", "tools/native/linkage.py")
        if sanitizer:
            linkage += ("--sanitizer", sanitizer)
        probe = str(self.root / "abi.exe")
        shared = [
            ("pins",), ("rustc", "-vV"), ("configure", HOST, sanitizer),
            ("cargo", "build", *NATIVE, "-p", "ito-lt-sys", "--example", "abi", REPORT),
            ("audit", "bridge", sanitizer),
            ("cmake", "--build", str(self.build), "--target", "ito_lt_checks", "--parallel", "4"),
            ("includes", self.build, True),
            (*linkage, "--bridge-bundle", str(self.root / "bridge.rlib"), probe),
            (*linkage, str(self.build / "tests/native/ito_lt_archive.exe")),
            *((*linkage, "--peer", str(self.peer / f"probe_{x}.exe")) for x in ("seed", "client", "address")),
            (probe,),
        ]
        ctest = ("ctest", "--test-dir", str(self.build))
        workspace = [
            (*ctest, "--show-only=json-v1"),
            (*ctest, "--output-on-failure", "--no-tests=error", "--parallel", "1"),
        ]
        bundle = ("--bridge-bundle", str(self.root / "contracts.rlib"))
        fixture = [
            ("cargo", "build", *FLAGS, *MANIFEST, "--bin", "restart_fixture", "--release", REPORT),
            ("cargo", "test", *NATIVE, *CONTRACTS, "--no-run", REPORT),
            ("audit", "contracts", sanitizer),
            (*linkage, "--managed", *bundle, str(self.root / "libtorrent.exe")),
            (*linkage, "--managed-peer", *bundle, str(self.root / "libtorrent_peer.exe")),
        ]
        packages = []
        for package in PACKAGES:
            test = ("cargo", "test", *NATIVE, "-p", package)
            packages.extend([test, (*test, "--", "--ignored", "--list")])
        contracts = ("cargo", "test", *NATIVE, *CONTRACTS, "--")
        tests = [(*contracts, "--test-threads=1"), (*contracts, "--ignored", "--list")]
        examples = [
            ("cargo", "metadata", "--locked", "--offline", "--no-deps", "--format-version", "1"),
            *(("cargo", "run", *NATIVE, "-p", "ito-profile", "--example", name) for name in ("one", "two")),
        ]
        return shared, workspace, fixture, packages, tests, examples

    def test_runners_reproduce_the_complete_release_without_sharing_artifacts(self):
        self.assert_split("")

    def test_address_keeps_every_test_and_audits_the_instrumented_products(self):
        self.assert_split("address")

    def assert_split(self, sanitizer):
        flags = ("--sanitizer", sanitizer) if sanitizer else ()
        shared, ctest, fixture, packages, tests, examples = self.commands(sanitizer)
        workspace = self.invoke("--release", *flags, "--windows-suite", "workspace")
        self.assertEqual(workspace, shared + ctest + packages + examples)
        contracts = self.invoke("--release", *flags, "--windows-suite", "contracts")
        self.assertEqual(contracts, shared + fixture + tests)
        complete = self.invoke("--release", *flags)
        self.assertEqual(complete, shared + ctest + fixture + packages + tests + examples)
        self.assertCountEqual(workspace + contracts, complete + shared)

    def test_either_worker_fails_on_any_ignored_case_or_command_failure(self):
        for sanitizer in ("", "address"):
            with self.subTest(sanitizer=sanitizer):
                self.check_refusals(sanitizer)

    def check_refusals(self, sanitizer):
        flags = ("--sanitizer", sanitizer) if sanitizer else ()
        shared, ctest, fixture, packages, tests, examples = self.commands(sanitizer)
        for suite, targets, commands in (
            ("workspace", PACKAGES, ctest + packages + examples),
            ("contracts", ("libtorrent", "libtorrent_peer"), fixture + tests),
        ):
            for target in targets:
                with self.subTest(target=target), self.assertRaisesRegex(SystemExit, "ignored native"):
                    self.invoke("--release", *flags, "--windows-suite", suite, ignored=target)
            for command in shared + commands:
                if command[0] in ("pins", "configure", "audit", "includes"):
                    continue
                with self.subTest(suite=suite, failure=command), self.assertRaisesRegex(SystemExit, "FAIL"):
                    self.invoke("--release", *flags, "--windows-suite", suite, fail=command)

    def test_partial_runs_require_exactly_one_supported_windows_release_suite(self):
        for platform, flags in (("linux", ["--release"]), ("darwin", ["--release"]), ("win32", []),
                                ("win32", ["--release", "--prepare-replay"]),
                                ("win32", ["--release", "--mounted-data"]),
                                ("win32", ["--sanitizer", "address"]),
                                ("darwin", ["--release", "--sanitizer", "address"]),
                                ("win32", ["--release", "--sanitizer", "address", "--mounted-data"]),
                                ("win32", ["--release", "--sanitizer", "address", "--prepare-replay"]),
                                ("win32", ["--release", "--sanitizer", "undefined"]),
                                ("win32", ["--release", "--windows-suite", "contracts"])):
            with self.subTest(platform=platform, flags=flags), contextlib.redirect_stderr(io.StringIO()), \
                    self.assertRaises(SystemExit) as error:
                self.invoke(*flags, "--windows-suite", "workspace", platform=platform)
            self.assertEqual(error.exception.code, 2)
