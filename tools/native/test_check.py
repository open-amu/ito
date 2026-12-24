"""The audit must inspect this build's output and its precise native feature set."""

import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from check import artifacts, check_contracts, contract_artifacts, rust_suites


class ArtifactTests(unittest.TestCase):
    def test_native_contracts_must_register_each_distinct_executable_and_run_it(self):
        disk, torrent, transport = [
            {"name": f"managed_{name}_contract",
             "command": [str(self.build / f"tests/native/ito_lt_{name}")]}
            for name in ("disk", "torrent", "transport")
        ]
        with patch("check.capture") as listing:
            listing.return_value = json.dumps({"tests": [disk, torrent, transport]})
            check_contracts(self.build)
            disabled = dict(transport, properties=[{"name": "DISABLED", "value": True}])
            for extra in ([], [transport, transport], [dict(transport, command=disk["command"])],
                          [disabled], [dict(transport, command=[])]):
                listing.return_value = json.dumps({"tests": [disk, torrent, *extra]})
                with self.subTest(extra=extra), self.assertRaisesRegex(ValueError, "transport"):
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


if __name__ == "__main__":
    unittest.main()


class MountedData(unittest.TestCase):
    def test_only_the_second_pass_excludes_rustdocs_executables_on_noexec_mounts(self):
        bridge, driver = ["-p", "ito-lt-sys"], ["-p", "ito-libtorrent"]
        targets = ["--test", "libtorrent", "--test", "libtorrent_peer"]
        self.assertEqual(rust_suites(bridge, driver, targets, False), (bridge, driver, targets))
        compiled = ["--lib", "--tests"]
        self.assertEqual(rust_suites(bridge, driver, targets, True),
                         (bridge + compiled, driver + compiled, targets))
