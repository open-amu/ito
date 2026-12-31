"""Check the exact, narrowly scoped patch applied to the pinned peer implementation."""

import tempfile
import unittest
from pathlib import Path

from peer_source import GENERATED, tagged, verify_copy
from source_fixture import linked_copy


LICENSE = b"/* BSD-3-Clause license header */\n"
READ = b"m_disk_thread.async_read(t->storage(), r, callback, flags);"
ERROR = b"write_dont_have(r.piece);"
HEADER = b'#include "libtorrent/disk_interface.hpp"'
RESERVE = b"if (m_recv_buffer.capacity() < 100"
QUOTA = b"request_bandwidth(download_channel, buffer_size);"
ARM = b"if (m_channel_state[download_channel] & peer_info::bw_network) return;"
GROW = b"if (grow_buffer)"
START = (b"bool const prev_choked = m_peer_choked;\n\t\tint bytes = int(bytes_transferred);"
         b"\n\t\tint sub_transferred = 0;\n\t\tdo {")
ADVANCE = b"sub_transferred = m_recv_buffer.advance_pos(bytes);"
END = b"m_recv_buffer.normalize(force_shrink);"
SITES = (HEADER, RESERVE, ARM, GROW, START, ADVANCE, END, READ, ERROR)
ORIGINAL = LICENSE + b"\n".join((HEADER, RESERVE, QUOTA, ARM, GROW, QUOTA, START, ADVANCE, END, READ, ERROR)) + b"\n"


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
        for site in SITES:
            for drift in (ORIGINAL.replace(site, b""), ORIGINAL + site):
                with self.subTest(drift=drift), self.assertRaisesRegex(ValueError, "sites"):
                    tagged(drift)

    def test_the_same_pressure_stops_socket_reads_and_in_buffer_delivery(self):
        generated = tagged(ORIGINAL)
        self.assertLess(generated.index(ARM), generated.index(b"ito_pause"))
        self.assertIn(b"if (grow_buffer &&", generated)
        self.assertEqual(generated.count(b"void peer_connection::ito_receive("), 1)
        self.assertLess(generated.index(b"ito_pause", generated.index(b"void peer_connection::ito_receive(")),
                        generated.index(ADVANCE))
        self.assertLess(generated.index(ADVANCE), generated.index(END))
        with self.assertRaisesRegex(ValueError, "sites"):
            tagged(ORIGINAL.replace(END, b"").replace(ADVANCE, END + ADVANCE))

    def test_callbacks_cannot_reserve_or_request_quota_with_unparsed_bytes(self):
        generated = tagged(ORIGINAL)
        guard = b"if (!m_recv_buffer.pos_at_end()) return;"
        self.assertIn(guard, generated)
        self.assertLess(generated.index(guard), generated.index(RESERVE))
        self.assertLess(generated.index(guard), generated.index(QUOTA))
        self.assertLess(generated.index(QUOTA), generated.index(ARM))
        for drift in (ORIGINAL.replace(QUOTA, b"", 1), ORIGINAL + QUOTA,
                      ORIGINAL.replace(RESERVE + b"\n" + QUOTA, QUOTA + b"\n" + RESERVE)):
            with self.assertRaisesRegex(ValueError, "sites"):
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
