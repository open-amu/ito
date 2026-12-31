"""The managed roster must be the only source of outgoing peer endpoints."""

from pathlib import Path
import shlex
import tempfile
import unittest
from unittest.mock import patch

import handshake_source
from compilation import public_abi
from dht_check import check_pex
from source_fixture import linked_copy


PINNED = b"""
void bt_peer_connection::on_holepunch() { }
m["ut_holepunch"] = holepunch_msg;
m_holepunch_id = std::uint8_t(m.dict_find_int_value("ut_holepunch", 0));
on_holepunch();
""" + handshake_source.RETRY

FILTER = b"""
void peer_list::apply_port_filter(port_filter const& filter
if ((filter.access((*i)->port) & port_filter::blocked) == 0)
"""

HEADER = b"""
int num_connections() const override { return int(m_connections.size()); }
connection_map m_connections;
"""
TORRENT = b"""
void clear_peers();
std::unique_ptr<peer_list> m_peer_list;
torrent_state get_peer_list_state();
void peers_erased(std::vector<torrent_peer*> const& peers);
void update_want_peers();
"""
PEER = b"""
private:
        void account_received_bytes(int bytes_transferred);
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

    def test_the_remote_listen_port_cannot_mark_an_inbound_endpoint_connectable(self):
        patched = handshake_source.restricted(PINNED)
        for site in (b'root.dict_find_int_value("p")', b"update_peer_port", b"received_listen_port"):
            self.assertNotIn(site, patched)
            for source in (PINNED.replace(site, b"changed"), PINNED + site):
                with self.assertRaisesRegex(ValueError, "retry endpoint"):
                    handshake_source.restricted(source)

    def test_only_unprivileged_connected_inbound_sources_without_retry_rights_survive(self):
        patched = handshake_source.port_filter(FILTER)
        self.assertEqual(patched.count(b"filter.access((*i)->port) & port_filter::blocked"), 1)
        self.assertIn(b"(*i)->port >= 1024 && incoming && !incoming->is_outgoing()", patched)
        self.assertIn(b"&& !(*i)->connectable", patched)
        for source in (FILTER * 2, FILTER.replace(b"blocked", b"other"), b""):
            with self.assertRaisesRegex(ValueError, "port filter"):
                handshake_source.port_filter(source)

    def test_archive_input_cannot_weaken_the_inbound_port_guard(self):
        with tempfile.TemporaryDirectory() as root:
            original = Path(root) / "peer_list.cpp"
            original.write_bytes(FILTER)
            output = Path(root) / handshake_source.PEER_LIST
            with patch.object(handshake_source, "PEERS", original):
                patched = handshake_source.port_filter(FILTER)
                output.write_bytes(patched)
                handshake_source.verify_copy(output)
                output.write_bytes(patched.replace(b">= 1024", b">= 1"))
                with self.assertRaisesRegex(ValueError, "protocol"):
                    handshake_source.verify_copy(output)

    def test_retry_changes_require_the_pinned_torrent_interface(self):
        header = handshake_source.torrent_header(TORRENT)
        self.assertIn(b"bool ito_forget_peer(tcp::endpoint const& peer);", header)
        for source in (header, TORRENT * 2, TORRENT.replace(b"peers_erased", b"other")):
            with self.assertRaisesRegex(ValueError, "retry interface"):
                handshake_source.torrent_header(source)

    def test_only_the_private_receive_continuation_may_extend_the_peer(self):
        header = handshake_source.peer_header(PEER)
        self.assertEqual(header.replace(b"void ito_receive(int bytes, bool prev_choked);\n\t\t", b""), PEER)
        for drift in (header, PEER * 2, PEER.replace(b"account_received_bytes", b"other")):
            with self.assertRaisesRegex(ValueError, "peer receive"):
                handshake_source.peer_header(drift)

    def test_only_the_pinned_session_torrent_and_peer_headers_are_overlaid(self):
        header = handshake_source.session_header(HEADER)
        self.assertIn(b"connection_map const& ito_connections() const", header)
        self.assertIn(b"TORRENT_ASSERT(is_single_thread())", header)
        for source in (HEADER * 2, HEADER.replace(b"m_connections;", b"another;"), header):
            with self.assertRaisesRegex(ValueError, "connection map"):
                handshake_source.session_header(source)
        with tempfile.TemporaryDirectory() as root:
            build = Path(root).resolve()
            original = build / "header"
            original.write_bytes(HEADER)
            overlay = build / handshake_source.OVERLAY
            output = overlay / handshake_source.HEADER
            output.parent.mkdir(parents=True)
            torrent = build / "torrent"
            torrent.write_bytes(TORRENT)
            retry = overlay / handshake_source.TORRENT_HEADER
            peer = build / "peer"
            peer.write_bytes(PEER)
            resume = overlay / handshake_source.PEER_HEADER
            with (patch.object(handshake_source, "SESSION", original),
                  patch.object(handshake_source, "TORRENT", torrent),
                  patch.object(handshake_source, "PEER", peer)):
                output.write_bytes(header)
                retry.write_bytes(TORRENT)
                resume.write_bytes(PEER)
                with self.assertRaisesRegex(ValueError, "retry interface"):
                    handshake_source.verify_overlay(build)
                retry.write_bytes(handshake_source.torrent_header(TORRENT))
                with self.assertRaisesRegex(ValueError, "peer receive"):
                    handshake_source.verify_overlay(build)
                resume.write_bytes(handshake_source.peer_header(PEER))
                self.assertEqual(handshake_source.verify_overlay(build), overlay)
                output.write_bytes(HEADER)
                with self.assertRaisesRegex(ValueError, "connection view"):
                    handshake_source.verify_overlay(build)
                output.unlink()
                original.write_bytes(header)
                with linked_copy(output, original), self.assertRaisesRegex(ValueError, "connection view"):
                    handshake_source.verify_overlay(build)
                (overlay / "libtorrent" / "version.hpp").touch()
                with self.assertRaisesRegex(ValueError, "contents"):
                    handshake_source.verify_overlay(build)

    def test_all_cpp_targets_must_use_the_same_header_before_vendor_includes(self):
        with tempfile.TemporaryDirectory() as root:
            root = Path(root).resolve()
            headers = root / "upstream"
            overlay = root / "session view"
            external = root / "wrong"
            (external / "libtorrent").mkdir(parents=True)

            def verify(*paths):
                command = shlex.join(["c++", *(f"-I{p}" for p in paths)])
                public_abi(command, headers, overlay)

            verify(overlay, headers)
            for paths in ((headers,), (overlay,), (headers, overlay), (overlay, overlay, headers),
                          (external, overlay, headers), (overlay, headers, external)):
                with self.assertRaisesRegex(ValueError, "headers"):
                    verify(*paths)
