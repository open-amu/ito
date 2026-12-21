"""The audit must inspect this build's output and its precise native feature set."""

import tempfile
import unittest
from pathlib import Path

from check import artifacts


class ArtifactTests(unittest.TestCase):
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
        unrelated = dict(self.script, package_id="unrelated", linked_paths=["native=/other"])
        self.assertEqual(artifacts([unrelated, self.probe, self.script]), (self.exe, self.build))
        for messages in ([unrelated, self.probe], [self.probe, self.script, self.script],
                         [self.probe, self.probe, self.script], [self.script]):
            with self.assertRaises(ValueError):
                artifacts(messages)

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
