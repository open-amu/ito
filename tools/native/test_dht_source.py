"""Pin discovery interception sites without needing a submodule in the core job."""

from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import dht_source
from linkage import check_linkage
from source_fixture import linked_copy
from test_linkage import ELF_SYMBOLS, linux


TRACKER = b"""#include "libtorrent/kademlia/dht_tracker.hpp"
m_send_fun(send)
bool dht_tracker::incoming_packet(aux::listen_socket_handle const& s
\t\t, udp::endpoint const& ep, span<char const> const buf)
\t{
parse_datagram();
\t\tfor (auto& n : m_nodes)
\t\t\tn.second.dht.incoming(s, m);
}
bool dht_tracker::send_packet(aux::listen_socket_handle const& s, entry& e, udp::endpoint const& addr)
\t{
m_send_fun(n->first, addr, m_send_buf, ec, {});
m_send_fun(s, addr, m_send_buf, ec, {});
}"""
SITE = b"interface_to_endpoints(iface, listen_socket_t::accept_incoming, ifs, eps);"
NODE = b"""#include "libtorrent/kademlia/get_peers.hpp"
void announce_fun(std::vector<std::pair<node_entry, std::string>> const& v
\t\t, node& node, int const listen_port, sha1_hash const& ih, announce_flags_t const flags)
\t{
\t\tfor (auto const& p : v)
\t\t{
\t\t\tauto o = node.m_rpc.allocate_observer<announce_observer>(algo
\t\t\t\t, p.first.ep(), p.first.id);
\t\t\te["q"] = "announce_peer";
\t\t\ta["port"] = listen_port;
\t\t\tif (flags & announce::implied_port) a["implied_port"] = 1;
\t\t\tnode.m_rpc.invoke(e, p.first.ep(), o);
\t\t}
\t}
void node::announce(sha1_hash const& info_hash, int listen_port, announce_flags_t const flags
\t, std::function<void(std::vector<tcp::endpoint> const&)> f)
{
\tif (listen_port == 0 && m_observer != nullptr) ...
\tget_peers(info_hash, std::move(f)
\t\t, std::bind(&announce_fun, _1, std::ref(*this)
\t\t, listen_port, info_hash, flags), flags);
}"""


class DiscoveryAuditTests(unittest.TestCase):
    def test_announcement_keeps_the_exact_grant_through_token_lookup_and_send(self):
        self.assertIn("ito_node.cpp", dht_source.ORIGINALS)
        self.assertEqual(dht_source.ORIGINALS["ito_node.cpp"], dht_source.SOURCE / "kademlia/node.cpp")
        guarded = dht_source.announcements(NODE)
        self.assertIn(b'#include "ito_lookup.hpp"', guarded)
        send, start = guarded.split(b"void node::announce(")
        checks = [b"f.target<::ito::native::discovery::LookupGrant>()", b"settings_pack::dht_read_only",
                  b"!grant", b"!grant->allows(listen_port)", b"|| flags", b"return;",
                  b"if (listen_port == 0", b"get_peers(info_hash, std::move(f)", b"std::bind(&announce_fun",
                  b"listen_port, info_hash, flags, authorization)"]
        self.assertEqual([start.index(site) for site in checks], sorted(start.index(site) for site in checks))
        self.assertLess(start.index(b"std::make_optional(*grant)"), start.index(b"std::move(f)"))
        self.assertIn(b"std::optional<::ito::native::discovery::LookupGrant> const& grant", send)
        self.assertLess(send.index(b"if (grant && grant->expired()) return;"), send.index(b"allocate_observer"))
        self.assertIn(b"node.m_rpc.invoke(e, p.first.ep(), o, grant ? &grant->permission : nullptr,", send)
        self.assertIn(b"grant ? grant->traversal : nullptr);", send)
        self.assertNotIn(b"node.m_rpc.invoke(e, p.first.ep(), o);", guarded)

    def test_changed_binding_or_a_second_announcement_send_blocks_generation(self):
        for site in (b"void announce_fun(", b"void node::announce(", b"node.m_rpc.invoke(",
                     b"#include \"libtorrent/kademlia/get_peers.hpp\"", b"get_peers(info_hash, std::move(f)",
                     b"std::bind(&announce_fun", b"listen_port, info_hash, flags), flags);",
                     b'a["port"] = listen_port;', b'e["q"] = "announce_peer";', b"flags & announce::implied_port"):
            for drift in (NODE.replace(site, b"modified"), NODE + site):
                with self.subTest(site=site), self.assertRaisesRegex(ValueError, "DHT announcement"):
                    dht_source.announcements(drift)

    def test_a_cancelled_lookup_must_be_stopped_before_the_next_send(self):
        header = b"#include <libtorrent/kademlia/get_peers.hpp>"
        invoke = b"bool get_peers::invoke(observer_ptr o)\n{\n\tif (m_done) return false;"
        send = b"return m_node.m_rpc.invoke(e, o->target_ep(), o);"
        body = b"\n".join([header, invoke, send, b"}"])
        guarded = dht_source.lookups(body)
        self.assertIn(b'#include "ito_lookup.hpp"', guarded)
        guarded_send = b"return m_node.m_rpc.invoke(e, o->target_ep(), o, grant ? &grant->permission : nullptr);"
        self.assertIn(guarded_send, guarded)
        self.assertLess(guarded.index(b"m_data_callback.target<"), guarded.index(guarded_send))
        self.assertLess(guarded.index(b"expired()"), guarded.index(guarded_send))
        self.assertNotIn(send, guarded)
        obfuscated = b"bool obfuscated_get_peers::invoke(observer_ptr o)\n{\n\t" + send + b"\n}"
        self.assertEqual(dht_source.lookups(body + obfuscated), guarded + obfuscated)
        for drift in (body * 2, body.replace(invoke, b""), body.replace(header, b""),
                      body.replace(send, b""), body.replace(invoke, send + invoke)):
            with self.assertRaisesRegex(ValueError, "DHT lookup"):
                dht_source.lookups(drift)

    def test_incoming_packets_are_filtered_before_they_reach_dht_state(self):
        patched = dht_source.filtered(TRACKER)
        self.assertEqual(patched.count(b"discovery::allowed(m_log, s, ep)"), 1)
        self.assertLess(patched.index(b"discovery::allowed(m_log, s, ep)"), patched.index(b"parse_datagram"))
        with self.assertRaisesRegex(ValueError, "KRPC"):
            dht_source.filtered(TRACKER.replace(b"incoming_packet", b"other"))

    def test_the_external_ip_vote_must_be_checked_before_node_dispatch(self):
        call = b"n.second.dht.incoming(s, m);"
        patched = dht_source.filtered(TRACKER)
        self.assertIn(b"if (n.second.dht.m_rpc.ito_valid_vote(m))", patched)
        self.assertLess(patched.index(b"parse_datagram"), patched.index(b"ito_valid_vote(m)"))
        self.assertLess(patched.index(b"ito_valid_vote(m)"), patched.index(call))
        for drift in (TRACKER.replace(call, b""), TRACKER + call,
                      TRACKER.replace(call, b"dispatch(m);"), call + TRACKER.replace(call, b"")):
            with self.assertRaisesRegex(ValueError, "KRPC"):
                dht_source.filtered(drift)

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

    def test_windows_keeps_the_system_protection_on_udp_and_tcp_without_changing_other_options(self):
        self.assertEqual(dht_source.UDP in dht_source.ORIGINALS, sys.platform == "win32")
        with tempfile.TemporaryDirectory() as root:
            for name, block in dht_source.PROTECTION.items():
                with self.subTest(unit=name):
                    original = Path(root) / "original"
                    output = Path(root) / name
                    before = b"v6_only(true)\n"
                    after = b"exclusive_address_use(true)\n"
                    if name == dht_source.SOCKETS:
                        after += dht_source.PROXY_LISTENER + SITE
                    source = before + block + after
                    expected = before + (dht_source.listeners(after) if name == dht_source.SOCKETS else after)
                    original.write_bytes(source)
                    with patch.dict(dht_source.ORIGINALS, {name: original}):
                        with patch.object(sys, "platform", "win32"):
                            output.write_bytes(expected)
                            dht_source.verify_copy(output)
                            output.write_bytes(expected + block)
                            with self.assertRaisesRegex(ValueError, "modified"):
                                dht_source.verify_copy(output)
                        if name == dht_source.SOCKETS:
                            with patch.object(sys, "platform", "linux"):
                                self.assertEqual(dht_source.expected(name), dht_source.listeners(source))
                    self.assertEqual(original.read_bytes(), source)

    def test_missing_changed_or_extra_ipv6_protection_sites_fail_the_build(self):
        for name, block in dht_source.PROTECTION.items():
            for drift in (b"", block * 2, block.replace(b"set_option", b"other"),
                          block + b"PROTECTION_LEVEL_UNRESTRICTED", block + b"v6_protection_level(0)",
                          block + b"IPV6_PROTECTION_LEVEL"):
                with self.subTest(unit=name, change=drift), self.assertRaisesRegex(ValueError, "IPv6"):
                    dht_source.system_protection(name, drift)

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
                path.write_bytes(dht_source.filtered(TRACKER))
                identical = path.rename(Path(root) / "identical")
                with linked_copy(path, identical), self.assertRaisesRegex(ValueError, "modified"):
                    dht_source.verify_copy(path)

    def test_discovery_requires_the_complete_bridge_and_a_single_sender(self):
        symbols = ELF_SYMBOLS + "".join(f"0000000000125590 T ito_lt_dht_{name}\n"
                                       for name in ("open", "close", "inspect", "query", "poll", "release"))
        sender = "0000000000125600 t libtorrent::dht::dht_tracker::send_packet(...)"
        check_linkage("linux", linux(), symbols + sender + " [clone .cold]", discovery=True)
        for altered in (symbols + sender, symbols.replace("send_packet", "missing"),
                        symbols.replace("ito_lt_dht_query", "missing"),
                        symbols.replace("ito_lt_dht_release", "missing")):
            with self.assertRaises(ValueError):
                check_linkage("linux", linux(), altered, discovery=True)
