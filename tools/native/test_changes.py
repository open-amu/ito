"""Exercise native job selection without relying on a truncated event file list."""

import subprocess
import unittest
from unittest.mock import patch

from changes import affects_native, changed


class SelectionTests(unittest.TestCase):
    def test_every_native_build_input_triggers_the_matrix(self):
        for path in ("native/ito-lt-sys/vendor/libtorrent", "tools/native/check.py",
                     "drivers/ito-libtorrent/src/lib.rs", "tools/check.sh",
                     "crates/ito-domain/src/task.rs", "adapters/ito-fs/src/lib.rs",
                     "limits/bt_session_connections.inc",
                     "tests/contracts/libtorrent.rs", "tests/contracts/libtorrent/formats.rs",
                     "tests/contracts/libtorrent_peer.rs", "tests/contracts/libtorrent_peer/seed.rs",
                     "tests/faults/checkpoint.rs", "tests/faults/checkpoint/process.rs",
                     "tests/src/selection.rs", "bench/network/capacity/main.rs",
                     ".github/workflows/ci.yml", ".cargo/config.toml", ".gitmodules",
                     "rust-toolchain.toml", "Cargo.lock", "Cargo.toml", "crates/ito-domain/Cargo.toml"):
            with self.subTest(path=path):
                self.assertTrue(affects_native(path))

    def test_non_native_changes_do_not_run_the_matrix(self):
        for path in ("tools/native-old/check.py", "tests/contracts/control.rs",
                     "docs/native.md", "tests/contracts/libtorrent_notes.rs"):
            self.assertFalse(affects_native(path))

    def test_gitlinks_and_deletions_are_checked_even_after_many_unrelated_changes(self):
        diff = b"docs/unrelated\0" * 1000 + b"native/old name\nfile\0docs/new name\0"
        with patch("changes.subprocess.check_output", return_value=diff) as run:
            self.assertTrue(changed("base"))
            command = run.call_args.args[0]
            for flag in ("--no-renames", "--ignore-submodules=none", "-z"):
                self.assertIn(flag, command)

    def test_a_missing_base_cannot_be_treated_as_an_empty_diff(self):
        with patch("changes.subprocess.check_output", side_effect=subprocess.CalledProcessError(1, "git")):
            with self.assertRaises(subprocess.CalledProcessError):
                changed("missing")


if __name__ == "__main__":
    unittest.main()
