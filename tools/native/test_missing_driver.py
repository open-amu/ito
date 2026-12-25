"""The driver-free restart host must survive Cargo replacing the native binary."""

import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from missing_driver import driver_free_host, fixture


class MissingDriverTests(unittest.TestCase):
    def setUp(self):
        workspace = tempfile.TemporaryDirectory()
        self.addCleanup(workspace.cleanup)
        self.root = Path(workspace.name).resolve()
        self.profile = self.root / "host/debug"
        self.profile.mkdir(parents=True)
        self.binary = self.profile / ("restart_fixture.exe" if os.name == "nt" else "restart_fixture")
        self.binary.write_bytes(b"no driver")
        self.message = {
            "reason": "compiler-artifact", "target": {"name": "restart_fixture", "kind": ["bin"]},
            "executable": str(self.binary), "features": [],
        }

    def test_only_the_featureless_host_from_the_current_build_can_run(self):
        valid = self.message
        self.assertEqual(fixture([valid], self.profile), self.binary)
        for invalid in ([], [valid, valid], [dict(valid, features=["native"])],
                        [dict(valid, target={"name": "restart_fixture", "kind": ["test"]})],
                        [valid, dict(valid, target={"name": "ito_libtorrent", "kind": ["lib"]})],
                        [valid, dict(valid, target={"name": "ito_lt_sys", "kind": ["lib"]})]):
            with self.subTest(records=invalid), self.assertRaises(ValueError):
                fixture(invalid, self.profile)
        with self.assertRaises(ValueError):
            fixture([valid], self.root)

    def test_native_build_cannot_replace_the_checked_driver_free_executable(self):
        with patch.dict(os.environ, CARGO_TARGET_DIR=str(self.root), ITO_WITHOUT_DRIVER="stale"):
            with patch("missing_driver.subprocess.check_output", return_value=json.dumps(self.message)) as cargo:
                with driver_free_host("host", False):
                    args = cargo.call_args.args[0]
                    for flag in ("--offline", "--locked", "--no-default-features"):
                        self.assertIn(flag, args)
                    self.assertNotIn("--features", args)
                    local = Path(os.environ["ITO_WITHOUT_DRIVER"])
                    self.binary.write_bytes(b"native")
                    self.assertEqual(local.read_bytes(), b"no driver")
                self.assertEqual(os.environ["ITO_WITHOUT_DRIVER"], "stale")
                self.assertFalse(local.exists())
