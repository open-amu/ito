"""The managed roster must be the only source of outgoing peer endpoints."""

from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import handshake_source
from dht_check import check_pex


PINNED = b"""
void bt_peer_connection::on_holepunch() { }
m["ut_holepunch"] = holepunch_msg;
m_holepunch_id = std::uint8_t(m.dict_find_int_value("ut_holepunch", 0));
on_holepunch();
"""


class HandshakeSourceTests(unittest.TestCase):
    def test_pex_fixture_requires_both_poll_and_explicit_admission(self):
        poll = "1234 T ito_lt_torrent_poll_pex\n"
        approve = "4321 T ito_lt_torrent_connect_peers\n"
        check_pex(poll + approve)
        for image in (poll, approve, poll * 2 + approve):
            with self.assertRaisesRegex(ValueError, "admission"):
                check_pex(image)

    def test_suppress_advertisement_negotiation_and_dispatch_as_one_change(self):
        patched = handshake_source.restricted(PINNED)
        self.assertNotIn(b'"ut_holepunch"', patched)
        self.assertIn(b"m_holepunch_id = 0;", patched)
        self.assertNotIn(b"on_holepunch();", patched)
        self.assertIn(b"void bt_peer_connection::on_holepunch()", patched)
        for source in (PINNED + b"on_holepunch();", PINNED + b'"ut_holepunch"',
                       PINNED.replace(b"std::uint8_t", b"unsigned")):
            with self.assertRaisesRegex(ValueError, "holepunch"):
                handshake_source.restricted(source)

    def test_source_copy_cannot_reintroduce_an_implicit_connect(self):
        with tempfile.TemporaryDirectory() as root:
            original = Path(root) / "source"
            original.write_bytes(PINNED)
            output = Path(root) / handshake_source.GENERATED
            with patch.object(handshake_source, "ORIGINAL", original):
                output.write_bytes(handshake_source.restricted(PINNED))
                handshake_source.verify_copy(output)
                output.write_bytes(output.read_bytes() + b"on_holepunch();")
                with self.assertRaisesRegex(ValueError, "protocol"):
                    handshake_source.verify_copy(output)
