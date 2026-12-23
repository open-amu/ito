"""Archive shape, pin evidence and redaction must survive failure paths."""

import json
from pathlib import Path
import tarfile
import tempfile
import unittest

from bench.baseline.manifest import CONFIG, licenses, settings
from bench.baseline.report import FILES, Report, numeric, private_destination, validate


class Evidence(unittest.TestCase):
    def test_cmake_requires_release_and_cannot_leak_build_paths(self):
        text = "\n".join(f"{key}:STRING=Release" for key in CONFIG)
        self.assertEqual(settings(text + "\nHOME:STRING=/private/foo").keys(), CONFIG)
        for invalid in (text.replace("Release", "Debug"), text + "\nlogging:BOOL=OFF",
                        text.replace("logging:STRING=Release", "logging:STRING=/tmp/foo")):
            with self.assertRaises(ValueError):
                settings(invalid)

    def test_complete_license_expression_is_kept_but_not_the_source_path(self):
        package = dict(name="probe", version="1.0", license="MIT OR Apache-2.0", path="/private")
        self.assertNotIn("path", licenses({"packages": [package]})[0])
        package["license"] = None
        with self.assertRaises(ValueError):
            licenses({"packages": [package]})

    def test_partial_manifests_private_fields_and_raw_strings_are_denied(self):
        with self.assertRaises(ValueError):
            validate({"format": 1})
        for record in [{"secret": 1}, {"rss": {"host": 1}}, {"rss": "/Users/example"},
                       {"rss": "10.0.1.2"}, {"rss": [float("nan")]}, {"rss": -1}]:
            with self.assertRaises(ValueError):
                numeric(record, {"rss"})
        numeric({"rss": [0, 1, 2]}, {"rss"})

    def test_archive_contains_only_the_four_approved_records_without_owner_metadata(self):
        with tempfile.TemporaryDirectory() as folder:
            parent = Path(folder).resolve()
            for series in ("../ab", "/Volumes", "", "ab/c"):
                with self.assertRaises(ValueError):
                    private_destination(parent, "macos", series, "f" * 40)
            root = private_destination(parent, "macos", "dev", "f" * 40)
            self.assertEqual(root.stat().st_mode & 0o777, 0o700)
            report = Report(root)
            report.write("samples.jsonl", {"result": "process"}, {"result"})
            report.write("samples.jsonl", {"result": "valid"}, {"result"})
            report.write("summary.json", "running")
            report.write("summary.json", "diagnostic")
            self.assertEqual(json.loads((root / "summary.json").read_text()), "diagnostic")
            (root / "manifest.json").write_text("{}")
            (root / "log").write_text("/Users/private")
            name, checksum = report.archive(parent)
            self.assertEqual(len(checksum), 64)
            with tarfile.open(parent / name) as archive:
                self.assertEqual(tuple(archive.getnames()), FILES)
                self.assertTrue(all(not m.uname and not m.gname for m in archive.getmembers()))
                self.assertEqual(len(archive.extractfile("samples.jsonl").readlines()), 2)

    def test_nested_manifest_records_do_not_admit_unchecked_device_or_build_properties(self):
        checksum = "a" * 64
        program = dict(provenance=True, sha256=checksum, libraries=["libSystem.B.dylib"])
        inventory = dict(commit="b"*40, profile="release", features=["native"], clean=True,
                         tools=dict.fromkeys(("clang", "cmake", "rustc", "cargo", "xcode"), "tool 1"),
                         cmake=dict.fromkeys(CONFIG, "OFF"), source_lock=checksum,
                         overlays={"PeerRead.cmake": checksum}, programs={"network_control": program},
                         native_licenses=dict.fromkeys(("boost", "libtorrent", "try_signal"), checksum),
                         packages=[dict(name="ito", version="1.0", license="Apache-2.0")])
        machine = dict(model="Mac17,8", chip="Apple M5 Pro", ram=24 << 30, system="27.3.1",
                       build="26C91", purge_authorized=True,
                       volume=dict(filesystem="apfs", case_sensitive=False, quota_bytes=200 << 30),
                       updates=dict(AutomaticDownload=0, AutomaticallyInstallMacOSUpdates=0,
                                    ConfigDataInstall=1, CriticalUpdateInstall=1))
        manifest = dict(format=1, builds=[inventory], device=machine, development=True,
                        commands=[["./tools/check.sh", "baseline", "session"]],
                        writes=dict(planned_bytes=1, actual_bytes=0, series_bytes=0))
        validate(manifest)
        for obj, key, bad in [(program, "libraries", ["/Users/private/lib"]),
                              (machine, "model", "local-hostname"),
                              (inventory, "source_lock", "not-a-hash"),
                              (manifest["commands"][0], 2, "/tmp/raw")]:
            old = obj[key]
            obj[key] = bad
            with self.assertRaises(ValueError):
                validate(manifest)
            obj[key] = old
