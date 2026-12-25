"""Check the exact, narrowly scoped patch applied to the pinned peer implementation."""

import tempfile
import unittest
from pathlib import Path

from peer_source import GENERATED, tagged, verify_copy
from source_fixture import linked_copy


LICENSE = b"/* BSD-3-Clause license header */\n"
READ = b"m_disk_thread.async_read(t->storage(), r, callback, flags);"
ERROR = b"write_dont_have(r.piece);"
ORIGINAL = LICENSE + READ + b"\n" + ERROR + b"\n"


class PeerReadTests(unittest.TestCase):
    def test_marks_only_the_peer_read_and_handles_only_local_rejection(self):
        generated = tagged(ORIGINAL)
        self.assertTrue(generated.startswith(LICENSE))
        self.assertTrue(generated.endswith(ERROR + b"\n"))
        self.assertEqual(generated.count(b"flags |= disk_interface::force_copy;"), 1)
        self.assertLess(generated.index(b"force_copy"), generated.index(READ))
        self.assertIn(b"if (error.ec == boost::asio::error::operation_aborted)", generated)
        self.assertIn(b"if (!m_disconnecting) write_reject_request(r);", generated)

    def test_upstream_drift_never_leaves_an_unmarked_or_duplicate_site(self):
        for site in (READ, ERROR):
            for drift in (ORIGINAL.replace(site, b""), ORIGINAL + site):
                with self.subTest(drift=drift), self.assertRaisesRegex(ValueError, "sites"):
                    tagged(drift)

    def test_audit_checks_the_entire_projection_and_rejects_symlinks(self):
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp) / GENERATED
            projected = tagged(ORIGINAL)
            output.write_bytes(projected)
            verify_copy(output, ORIGINAL)
            for altered in (ORIGINAL, projected[len(LICENSE):], projected + b"//changed"):
                output.write_bytes(altered)
                with self.assertRaisesRegex(ValueError, "modified"):
                    verify_copy(output, ORIGINAL)
            linked = Path(temp) / "alias"
            output.write_bytes(projected)
            with linked_copy(linked, output), self.assertRaisesRegex(ValueError, "modified"):
                verify_copy(linked, ORIGINAL)


if __name__ == "__main__":
    unittest.main()
