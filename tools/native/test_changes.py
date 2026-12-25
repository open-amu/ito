"""Exercise native job selection without relying on a truncated event file list."""

import subprocess
import unittest
from unittest.mock import patch

from changes import affects_native, affects_platform, changed


class SelectionTests(unittest.TestCase):
    def test_every_native_build_input_triggers_the_matrix(self):
        for path in ("native/ito-lt-sys/vendor/libtorrent", "tools/native/check.py", "tools/ci/remount.sh",
                     "drivers/ito-libtorrent/src/lib.rs", "tools/check.sh", "tools/check.py",
                     "crates/ito-domain/src/task.rs", "adapters/ito-fs/src/lib.rs",
                     "limits/bt_session_connections.inc",
                     "tests/contracts/libtorrent.rs", "tests/contracts/libtorrent/formats.rs",
                     "tests/contracts/libtorrent_peer.rs", "tests/contracts/libtorrent_peer/seed.rs",
                     "tests/faults/checkpoint.rs", "tests/faults/checkpoint/process.rs",
                     "tests/faults/lost_writer.rs", "tests/faults/lost_writer/reconnect.rs",
                     "tests/faults/offline.rs", "tests/faults/offline/pending.rs",
                     "tests/faults/network/physical.rs", "tests/faults/restart/peer.rs",
                     "tests/faults/keychain.rs", "tests/faults/keychain/rotation.rs",
                     "tests/faults/wan.rs", "tests/faults/wan/switch.rs",
                     "tests/src/selection.rs", "bench/network/capacity/main.rs",
                     ".github/workflows/ci.yml", ".cargo/config.toml", ".gitmodules",
                     "rust-toolchain.toml", "Cargo.lock", "Cargo.toml", "crates/ito-domain/Cargo.toml"):
            with self.subTest(path=path):
                self.assertTrue(affects_native(path))

    def test_non_native_changes_do_not_run_the_matrix(self):
        for path in ("tools/native-old/check.py", "tests/contracts/control.rs",
                     "docs/native.md", "tests/contracts/libtorrent_notes.rs"):
            self.assertFalse(affects_native(path))

    def test_every_platform_archive_input_triggers_the_target_checks(self):
        for path in ("adapters/ito-tracker/src/tls.rs", "adapters/ito-credentials/src/windows.rs",
                     "adapters/ito-credentials/examples/system_store/probe.rs",
                     "adapters/ito-wintrust-sys/Cargo.toml", "adapters/ito-wintrust-sys/src/lib.rs",
                     "adapters/ito-wintrust-sys/build.rs",
                     "adapters/ito-wintrust-sys/third_party/rustls-platform-verifier/windows.rs",
                     "crates/ito-ports/src/sources.rs", "crates/ito-domain/src/network/settings.rs",
                     "limits/bt_session_connections.inc", "tools/network/platforms.py",
                     "tools/network/store_android.py", "tools/check.sh", "tools/check.py",
                     ".github/workflows/ci.yml", ".cargo/config.toml",
                     "Cargo.toml", "Cargo.lock", "rust-toolchain.toml"):
            with self.subTest(path=path):
                self.assertTrue(affects_platform(path))

    def test_engine_only_changes_do_not_rebuild_target_archives(self):
        for path in ("native/ito-lt-sys/cpp/abi.cpp", "drivers/ito-libtorrent/src/lib.rs",
                     "crates/ito-engine/src/network/tracker.rs", "adapters/ito-fs/src/lib.rs",
                     "adapters/ito-tracker-old/src/lib.rs", "drivers/ito-libtorrent/Cargo.toml",
                     "adapters/ito-wintrust-sys-old/src/lib.rs",
                     "tools/network/smoke.py", "tools/native/check.py"):
            with self.subTest(path=path):
                self.assertFalse(affects_platform(path))

    def test_each_scope_reads_the_same_complete_diff(self):
        diff = b"tools/network/smoke.py\0adapters/ito-credentials/src/lib.rs\0"
        with patch("changes.subprocess.check_output", return_value=diff):
            self.assertTrue(changed("base", "platform"))
            self.assertTrue(changed("base", "native"))
        with patch("changes.subprocess.check_output", return_value=b"tools/network/smoke.py\0"):
            self.assertFalse(changed("base", "platform"))
            self.assertFalse(changed("base", "native"))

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
