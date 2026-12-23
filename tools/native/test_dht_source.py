"""Pin discovery interception sites without needing a submodule in the core job."""

from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import dht_source
from linkage import check_linkage
from test_linkage import ELF_SYMBOLS, linux


TRACKER = b"""#include "libtorrent/kademlia/dht_tracker.hpp"
m_send_fun(send)
bool dht_tracker::incoming_packet(aux::listen_socket_handle const& s
\t\t, udp::endpoint const& ep, span<char const> const buf)
\t{
parse_datagram();
}
bool dht_tracker::send_packet(aux::listen_socket_handle const& s, entry& e, udp::endpoint const& addr)
\t{
m_send_fun(n->first, addr, m_send_buf, ec, {});
m_send_fun(s, addr, m_send_buf, ec, {});
}"""
SITE = b"interface_to_endpoints(iface, listen_socket_t::accept_incoming, ifs, eps);"


class DiscoveryAuditTests(unittest.TestCase):
    def test_incoming_packets_are_filtered_before_they_reach_dht_state(self):
        patched = dht_source.filtered(TRACKER)
        self.assertEqual(patched.count(b"discovery::allowed(m_log, s, ep)"), 1)
        self.assertLess(patched.index(b"discovery::allowed(m_log, s, ep)"), patched.index(b"parse_datagram"))
        with self.assertRaisesRegex(ValueError, "KRPC"):
            dht_source.filtered(TRACKER.replace(b"incoming_packet", b"other"))

    def test_both_send_sites_are_guarded_and_any_new_or_moved_callback_is_rejected(self):
        patched = dht_source.filtered(TRACKER)
        self.assertEqual(patched.count(b"discovery::allowed(m_log, s, addr)"), 1)
        self.assertLess(patched.index(b"discovery::allowed"), patched.index(b"m_send_fun(n"))
        self.assertLess(patched.index(b"discovery::allowed"), patched.index(b"m_send_fun(s,"))
        for drift in (TRACKER * 2, TRACKER + b"m_send_fun(", TRACKER.replace(b"s, addr", b"x, addr")):
            with self.assertRaisesRegex(ValueError, "KRPC"):
                dht_source.filtered(drift)
        self.assertIn(b"enable_incoming_tcp", dht_source.listeners(dht_source.PROXY_LISTENER + SITE))
        for drift in (b"", SITE * 2):
            with self.assertRaisesRegex(ValueError, "TCP"):
                dht_source.listeners(drift)

    def test_tcp_only_proxies_never_receive_an_implicit_wildcard_udp_listener(self):
        block = dht_source.PROXY_LISTENER
        patched = dht_source.listeners(block + SITE)
        self.assertNotIn(b"address_v4::any()", patched)
        self.assertIn(b"proxy_type) == settings_pack::none", patched)
        self.assertIn(b"enable_incoming_tcp", patched)
        for change in (b"", block * 2, block.replace(b"eps.emplace_back", b"other.emplace_back")):
            with self.assertRaisesRegex(ValueError, "proxy UDP"):
                dht_source.listeners(change + SITE)

    def test_build_tree_must_contain_the_exact_guarded_regular_file(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / dht_source.GUARDED
            original = Path(root) / "source"
            original.write_bytes(TRACKER)
            with patch.dict(dht_source.ORIGINALS, {path.name: original}):
                path.write_bytes(dht_source.filtered(TRACKER))
                dht_source.verify_copy(path)
                path.write_bytes(TRACKER)
                with self.assertRaisesRegex(ValueError, "modified"):
                    dht_source.verify_copy(path)
                path.unlink()
                path.symlink_to(original)
                with self.assertRaisesRegex(ValueError, "modified"):
                    dht_source.verify_copy(path)

    def test_discovery_requires_the_complete_bridge_and_a_single_sender(self):
        symbols = ELF_SYMBOLS + "".join(f"0000000000125590 T ito_lt_dht_{name}\n"
                                       for name in ("open", "close", "inspect", "query", "poll"))
        sender = "0000000000125600 t libtorrent::dht::dht_tracker::send_packet(...)"
        check_linkage("linux", linux(), symbols + sender + " [clone .cold]", discovery=True)
        for altered in (symbols + sender, symbols.replace("send_packet", "missing"),
                        symbols.replace("ito_lt_dht_query", "missing")):
            with self.assertRaises(ValueError):
                check_linkage("linux", linux(), altered, discovery=True)
