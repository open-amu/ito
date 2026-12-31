"""The audit must inspect this build's output and its precise native feature set."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from check import (
    artifacts, check_contracts, contract_artifacts, harness_arguments, run_profile_examples, rust_suites,
)


MSVC_LIBS = [
    "static=ito_lt", "static=torrent-rasterbar", "dylib=bcrypt", "dylib=mswsock",
    "dylib=ws2_32", "dylib=iphlpapi", "dylib=crypt32", "dylib=advapi32",
]


class ArtifactTests(unittest.TestCase):
    def test_only_windows_loopback_contracts_run_one_case_at_a_time(self):
        contracts = ["--test", "libtorrent", "--test", "libtorrent_peer"]
        with patch("check.sys.platform", "win32"):
            self.assertEqual(harness_arguments(contracts), ["--", "--test-threads=1"])
            self.assertEqual(harness_arguments(["-p", "ito-lt-sys"]), [])
        with patch("check.sys.platform", "linux"):
            self.assertEqual(harness_arguments(contracts), [])

    def test_native_contracts_must_register_each_distinct_executable_and_run_it(self):
        disk, torrent, transport = [
            {"name": f"managed_{name}_contract",
             "command": [str(self.build / f"tests/native/ito_lt_{name}")]}
            for name in ("disk", "torrent", "transport")
        ]
        seed = {"name": "seed_disk_contract",
                "command": [str(self.build / "probe/seeding/probe_seed_disk")]}
        tests = [disk, torrent, transport, seed]
        for platform in ("linux", "darwin"):
            with patch("check.sys.platform", platform), patch("check.capture") as listing:
                listing.return_value = json.dumps({"tests": tests})
                check_contracts(self.build)
                for target in tests:
                    others = [test for test in tests if test != target]
                    disabled = dict(target, properties=[{"name": "DISABLED", "value": True}])
                    for extra in ([], [target, target], [dict(target, command=others[0]["command"])],
                                  [disabled], [dict(target, command=[])]):
                        listing.return_value = json.dumps({"tests": [*others, *extra]})
                        with self.subTest(platform=platform, target=target["name"], extra=extra), \
                                self.assertRaisesRegex(ValueError, target["name"]):
                            check_contracts(self.build)

    @patch("check.sys.platform", "win32")
    def test_windows_requires_the_udp_protection_test_and_exe_suffix(self):
        tests = [{"name": f"managed_{name}_contract",
                  "command": [str(self.build / f"tests/native/ito_lt_{name}.exe")]}
                 for name in ("disk", "torrent", "transport")]
        protection = {"name": "windows_ipv6_protection",
                      "command": [str(self.build / "tests/native/ito_lt_ipv6_protection.exe")]}
        with patch("check.capture") as listing:
            listing.return_value = json.dumps({"tests": [*tests, protection]})
            check_contracts(self.build)
            for extra in ([], [dict(protection, command=[protection["command"][0][:-4]])]):
                listing.return_value = json.dumps({"tests": [*tests, *extra]})
                with self.assertRaisesRegex(ValueError, "windows_ipv6_protection"):
                    check_contracts(self.build)

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.build = self.root / "out/cmake/plain"
        self.exe = self.root / "abi"
        self.exe.touch()
        (self.build / "lib").mkdir(parents=True)
        self.probe = {
            "reason": "compiler-artifact", "package_id": "bridge",
            "target": {"kind": ["example"], "name": "abi"},
            "features": ["native"], "executable": str(self.exe),
        }
        self.script = {
            "reason": "build-script-executed", "package_id": "bridge",
            "linked_libs": ["static=ito_lt", "static=torrent-rasterbar", "dylib=c++"],
            "linked_paths": [f"native={self.build}/lib"], "out_dir": str(self.root / "out"),
        }
        if sys.platform == "win32":
            self.script["linked_libs"] = MSVC_LIBS

    @patch("check.sys.platform", "win32")
    def test_the_windows_bridge_rejects_unlisted_and_modified_libraries_even_outside_its_bundle(self):
        script = dict(self.script, linked_libs=MSVC_LIBS)
        self.assertEqual(artifacts([self.probe, script]), (self.exe, self.build))
        for links in (MSVC_LIBS + ["static:-bundle=custom"], MSVC_LIBS + ["static:+whole-archive=ssl"],
                      MSVC_LIBS + ["dylib=stdc++"], MSVC_LIBS + ["dylib=dbghelp"],
                      MSVC_LIBS[:-1], MSVC_LIBS + ["dylib=ws2_32"]):
            with self.subTest(links=links), self.assertRaises(ValueError):
                artifacts([self.probe, dict(script, linked_libs=links)])

    @patch("check.sys.platform", "win32")
    def test_unrelated_build_scripts_cannot_restate_a_windows_library_by_case_or_extension(self):
        script = dict(self.script, linked_libs=MSVC_LIBS)
        for link in ("static=ITO_LT", "static:+verbatim=Torrent-Rasterbar.lib", "static=other:ito_lt",
                     r"static:+verbatim=C:\sdk\ITO_LT.lib"):
            other = dict(self.script, package_id="extra", linked_libs=[link])
            with self.subTest(link=link), self.assertRaisesRegex(ValueError, "owner"):
                artifacts([self.probe, script, other])

    @patch("check.sys.platform", "win32")
    def test_the_asan_bridge_and_contract_must_link_the_same_runtime_and_nonbundled_thunk(self):
        links = [*MSVC_LIBS[:2], "dylib=clang_rt.asan_dynamic-x86_64", *MSVC_LIBS[2:],
                 "dylib=dbghelp", "static:-bundle=clang_rt.asan_dynamic_runtime_thunk-x86_64"]
        script = dict(self.script, linked_libs=links)
        product = dict(self.probe, package_id="contracts", target={"name": "libtorrent", "kind": ["test"]})
        bridge = dict(self.probe, target={"name": "ito_lt_sys", "kind": ["lib"]})
        messages = [self.probe, product, bridge, script]
        expected = (self.exe, self.build)
        self.assertEqual(artifacts(messages, sanitizer="address"), expected)
        self.assertEqual(contract_artifacts(messages, "libtorrent", sanitizer="address"), expected)
        with self.assertRaises(ValueError):
            artifacts(messages)
        for invalid in (MSVC_LIBS, links[:-1], links[:-2] + links[-1:], links[:2] + links[3:],
                        links + ["static:-bundle=custom"]):
            with self.subTest(links=invalid), self.assertRaises(ValueError):
                contract_artifacts([product, bridge, dict(script, linked_libs=invalid)],
                                   "libtorrent", sanitizer="address")

    def test_unrelated_build_scripts_cannot_replace_the_probes_link_directory(self):
        unrelated = dict(self.script, package_id="unrelated", linked_libs=["static=sqlite3"],
                         linked_paths=["native=/other"])
        self.assertEqual(artifacts([unrelated, self.probe, self.script]), (self.exe, self.build))
        for messages in ([unrelated, self.probe], [self.probe, self.script, self.script],
                         [self.probe, self.probe, self.script], [self.script]):
            with self.assertRaises(ValueError):
                artifacts(messages)

    def test_libtorrent_and_the_bridge_have_only_one_static_link_owner(self):
        for link in ("static=ito_lt", "torrent-rasterbar", "static=torrent-rasterbar",
                     "static:+bundle=torrent-rasterbar", "dylib=torrent-rasterbar"):
            other = dict(self.script, package_id="extra", linked_libs=[link])
            with self.subTest(link=link), self.assertRaisesRegex(ValueError, "owner"):
                artifacts([self.probe, self.script, other])

    def test_only_the_managed_binary_and_its_bridge_can_prove_the_contract_build(self):
        binary = dict(self.probe, package_id="contracts",
                      target={"name": "libtorrent", "kind": ["test"]})
        bridge = dict(self.probe, target={"name": "ito_lt_sys", "kind": ["lib"]})
        artifacts = [binary, bridge, self.script]
        self.assertEqual(contract_artifacts(artifacts, "libtorrent"), (self.exe, self.build))
        for invalid in ([self.probe, bridge, self.script], [binary, self.script],
                        [binary, dict(bridge, features=["default", "native"]), self.script],
                        [binary, bridge, dict(self.script, package_id="contracts")],
                        [*artifacts, bridge], [*artifacts, binary]):
            with self.assertRaises(ValueError):
                contract_artifacts(invalid, "libtorrent")

        peer = dict(binary, target={"name": "libtorrent_peer", "kind": ["test"]})
        with self.assertRaises(ValueError):
            contract_artifacts(artifacts, "libtorrent_peer")
        self.assertEqual(contract_artifacts([*artifacts, peer], "libtorrent_peer"),
                         (self.exe, self.build))

    def test_a_benchmark_must_use_its_own_bridge_and_cannot_be_replaced_by_a_test(self):
        binary = dict(self.probe, package_id="contracts",
                      target={"name": "network", "kind": ["bench"]})
        test = dict(binary, target={"name": "network", "kind": ["test"]},
                    executable=str(self.root / "unrelated"))
        bridge = dict(self.probe, target={"name": "ito_lt_sys", "kind": ["lib"]})
        messages = [bridge, self.script]
        self.assertEqual(contract_artifacts([test, binary, *messages], "network", kind="bench"),
                         (self.exe, self.build))
        for kind, items in (("test", [binary]), ("bench", [test]), ("bench", [binary, binary]),
                            ("example", [self.probe])):
            with self.assertRaises(ValueError):
                contract_artifacts([*items, *messages], "network", kind=kind)

    def test_a_missing_or_extra_feature_fails_the_audit(self):
        for features in ([], ["native", "extra"]):
            with self.assertRaisesRegex(ValueError, "features"):
                artifacts([dict(self.probe, features=features), self.script])

    def test_unexpected_static_libraries_or_search_paths_fail_the_audit(self):
        (self.root / "other/lib").mkdir(parents=True)
        for script in (
            dict(self.script, linked_libs=["static=ito_lt", "dylib=torrent-rasterbar"]),
            dict(self.script, linked_libs=self.script["linked_libs"] + ["static=ssl"]),
            dict(self.script, linked_paths=self.script["linked_paths"] + ["native=/usr/local"]),
            dict(self.script, linked_paths=[f"native={self.root}/other/lib"]),
        ):
            with self.assertRaises(ValueError):
                artifacts([self.probe, script])


class NativeSuites(unittest.TestCase):
    def test_managed_profile_example_is_registered_only_for_the_native_host(self):
        manifest = Path(__file__).resolve().parents[2] / "Cargo.toml"
        report = subprocess.check_output([
            "cargo", "metadata", "--locked", "--offline", "--no-deps", "--format-version", "1",
            "--manifest-path", manifest,
        ], encoding="utf-8")
        profile, = (package for package in json.loads(report)["packages"]
                    if package["name"] == "ito-profile")
        examples = {target["name"]: target.get("required-features", [])
                    for target in profile["targets"] if target["kind"] == ["example"]}
        self.assertEqual(examples.get("managed_profile"), ["native"])

    def test_only_the_second_pass_excludes_rustdocs_executables_on_noexec_mounts(self):
        common = ["--locked", "--offline", "--no-default-features", "--features", "native"]
        packages = [[*common, "-p", package]
                    for package in ("ito-lt-sys", "ito-libtorrent", "ito-profile")]
        targets = [*common, "--manifest-path", "tests/Cargo.toml",
                   "--test", "libtorrent", "--test", "libtorrent_peer"]
        self.assertEqual(rust_suites(common, False), (*packages, targets))
        compiled = ["--lib", "--tests"]
        self.assertEqual(rust_suites(common, True),
                         (*(package + compiled for package in packages), targets))

    def test_every_profile_example_runs_with_the_native_test_build(self):
        flags = ["--target", "example-host", "--features", "native", "--release", "-p", "ito-profile"]
        packages = [
            {"name": "ito-lt-sys", "targets": [{"kind": ["example"], "name": "abi"}]},
            {"name": "ito-profile", "targets": [
                {"kind": ["lib"], "name": "ito_profile"},
                {"kind": ["example"], "name": "managed_profile"},
                {"kind": ["example"], "name": "reader"},
            ]},
        ]
        with patch("check.capture", return_value=json.dumps({"packages": packages})), \
                patch("check.run") as run:
            run_profile_examples(flags)
        self.assertEqual([call.args for call in run.call_args_list], [
            ("cargo", "run", *flags, "--example", "managed_profile"),
            ("cargo", "run", *flags, "--example", "reader"),
        ])


if __name__ == "__main__":
    unittest.main()
