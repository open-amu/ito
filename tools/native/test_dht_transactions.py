"""A delayed KRPC reply must not satisfy a new read at the same endpoint."""

import unittest

from dht_transactions import header, rpc


FIELD = b"std::unordered_multimap<std::uint16_t, observer_ptr> m_transactions;"
SIGNATURE = b"bool invoke(entry& e, udp::endpoint const& target\n\t\t, observer_ptr o);"
SOURCE = b"""
#include <libtorrent/kademlia/rpc_manager.hpp>
#include <cinttypes>
    t.second->abort();
    TORRENT_ASSERT(t.second->flags & observer::flag_queried);
    TORRENT_ASSERT(!(t.second->flags & observer::flag_failed));
    TORRENT_ASSERT(!(t.second->flags & observer::flag_alive));
    TORRENT_ASSERT(t.second);
void rpc_manager::unreachable(udp::endpoint const& ep)
{
\t\tTORRENT_ASSERT(i->second);
\t\tif (i->second->target_ep() != ep) { ++i; continue; }
\t\tobserver_ptr o = i->second;
    m_log->log(dht_logger::rpc_manager, "[%u] found transaction [ tid: %d ]"
        , o->algorithm()->id(), i->first);
}
bool rpc_manager::incoming(msg const& m, node_id* id)
{
\tauto transaction_id = m.message.dict_find_string_value("t");
\tif (transaction_id.empty()) return false;

\tauto ptr = transaction_id.begin();
\tstd::uint16_t const tid = transaction_id.size() != 2 ? std::uint64_t(0xffff) : aux::read_uint16(ptr);

\tobserver_ptr o;
\tauto range = m_transactions.equal_range(tid);
\tfor (auto i = range.first; i != range.second; ++i)
\t{
\t\tif (m.addr != i->second->target_ep()) continue;
\t\to = i->second;
\t\ti = m_transactions.erase(i);
\t\tbreak;
\t}
    m_log->log(dht_logger::rpc_manager, "[%u] reply with transaction id: %d from %s"
        , o->algorithm()->id(), int(transaction_id.size())
        , print_endpoint(m.addr).c_str());
\to->reply(m);
\treturn m_table.node_seen(*id, m.addr, rtt);
}
time_duration rpc_manager::tick()
{
\t\tobserver_ptr o = i->second;
        if (o->flags & observer::flag_done) continue;
    m_log->log(dht_logger::rpc_manager, "[%u] timing out transaction id: %d from: %s"
        , o->algorithm()->id(), i->first
        , print_endpoint(o->target_ep()).c_str());
    m_log->log(dht_logger::rpc_manager, "[%u] short-timing out transaction id: %d from: %s"
        , o->algorithm()->id(), i->first
        , print_endpoint(o->target_ep()).c_str());
}
bool rpc_manager::invoke(entry& e, udp::endpoint const& target_addr
\t, observer_ptr o)
{
\tstd::string transaction_id;
\ttransaction_id.resize(2);
\tchar* out = &transaction_id[0];
\tstd::uint16_t const tid = std::uint16_t(random(0xffff));
\taux::write_uint16(tid, out);
\te["t"] = transaction_id;
\tif (m_settings.get_bool(settings_pack::dht_read_only)) e["ro"] = 1;
\tif (m_sock_man->send_packet(m_sock, e, target_addr))
\t{
\t\tm_transactions.emplace(tid, o);
\t}
}
"""


class TransactionTests(unittest.TestCase):
    def test_an_announcement_charges_its_traversal_until_the_last_rpc_finishes(self):
        source = header(SIGNATURE + b"\nprivate:\n" + FIELD)
        self.assertIn(b"std::shared_ptr<void> traversal = {}", source)
        self.assertIn(b"std::shared_ptr<void> traversal;", source)
        send = rpc(SOURCE).split(b"bool rpc_manager::invoke", 1)[1]
        self.assertIn(b"std::shared_ptr<void> traversal)", send)
        self.assertIn(b"grant != nullptr, std::move(traversal)", send)

    def test_one_nonwrapping_counter_lives_in_each_manager_with_a_full_width_key(self):
        source = SIGNATURE + b"\nprivate:\n" + FIELD
        result = header(source)
        self.assertIn(b"std::unordered_multimap<std::uint64_t, ito_request> m_transactions;", result)
        self.assertIn(b"observer_ptr reply;", result)
        self.assertIn(b"std::uint64_t nonce;", result)
        self.assertIn(b"std::weak_ptr<void> permission;", result)
        self.assertIn(b"return guarded && permission.expired();", result)
        self.assertIn(b"std::weak_ptr<void> const* grant = nullptr", result)
        self.assertIn(b"bool ito_valid_vote(msg const& m) const;", result)
        self.assertIn(b"std::uint32_t m_ito_transaction = 0;", result)
        self.assertNotIn(b"static", result)
        for drift in (result, source * 2, source.replace(b"uint16_t", b"uint32_t"),
                      source.replace(b"private:", b"public:"), source + b"m_ito_transaction",
                      FIELD, source + SIGNATURE, source + b"ito_request"):
            with self.assertRaisesRegex(ValueError, "RPC"):
                header(drift)

    def test_only_read_only_requests_spend_serials_and_the_full_id_is_recorded_after_send(self):
        source = rpc(SOURCE)
        send = source[source.index(b"bool rpc_manager::invoke"):]
        order = [b"settings_pack::dht_read_only", b"if (read_only && m_ito_transaction == UINT32_MAX) return false;",
                 b"transaction_id.resize(read_only ? 16 : 2)", b"if (read_only)",
                 b"(std::uint64_t(++m_ito_transaction) << 32) | random(UINT32_MAX)",
                 b"aux::write_uint64(tid, out);", b"nonce = std::uint64_t(random(UINT32_MAX)) << 32;",
                 b"nonce |= random(UINT32_MAX);", b"aux::write_uint64(nonce, out);",
                 b"else", b"tid = random(0xffff);",
                 b"aux::write_uint16(tid, out);", b'e["t"] = transaction_id;',
                 b'if (read_only) e["ro"] = 1;', b"m_sock_man->send_packet", b"m_transactions.emplace(tid,",
                 b"ito_request{o, nonce,", b"grant ? *grant : std::weak_ptr<void>{}, grant != nullptr"]
        positions = [send.index(site) for site in order]
        self.assertEqual(positions, sorted(positions))
        self.assertEqual(source.count(b"++m_ito_transaction"), 1)

    def test_invalid_lengths_are_rejected_before_consulting_the_full_id_and_remote(self):
        source = rpc(SOURCE)
        self.assertNotIn(b"std::uint64_t(0xffff)", source)
        order = [b"settings_pack::dht_read_only", b"transaction_id.size() != (read_only ? 16u : 2u)) return false;",
                 b"std::uint64_t const tid = read_only ? aux::read_uint64(ptr) : aux::read_uint16(ptr);",
                 b"std::uint64_t const nonce = read_only ? aux::read_uint64(ptr) : 0;",
                 b"m_transactions.equal_range(tid)", b"if (m.addr != i->second.reply->target_ep()) continue;",
                 b"if (nonce != i->second.nonce) continue;",
                 b"m_transactions.erase(i)"]
        incoming = source[source.index(b"bool rpc_manager::incoming"):]
        positions = [incoming.index(site) for site in order]
        self.assertEqual(positions, sorted(positions))
        self.assertEqual(source.count(b'%" PRIu64 "'), 3)
        self.assertIn(b"reply with transaction id size: %d", source)

    def test_revocation_aborts_observers_before_late_nodes_can_update_the_shared_table(self):
        source = rpc(SOURCE)
        incoming = source[source.index(b"bool rpc_manager::incoming"):source.index(b"time_duration rpc_manager::tick")]
        order = [b"if (nonce != i->second.nonce) continue;", b"i->second.revoked()", b"m_transactions.erase(i)",
                 b"ito_cancel(o);", b"return false;", b"o->reply(m);", b"m_table.node_seen("]
        end = 0
        for site in order:
            self.assertIn(site, incoming[end:])
            end = incoming.index(site, end) + len(site)
        self.assertLess(source.index(b"o->flags |= observer::flag_no_id;"), source.index(b"o->abort();"))
        self.assertEqual(source.count(b"ito_cancel(o);"), 3, "reply, timeout and unreachable")
        self.assertIn(b"t.second.reply->abort();", source)
        for start in (b"void rpc_manager::unreachable", b"time_duration rpc_manager::tick"):
            block = source[source.index(start):].split(b"\n}", 1)[0]
            self.assertIn(b"i->second.revoked()", block)
            self.assertLess(block.index(b"i = m_transactions.erase(i);"), block.index(b"ito_cancel(o);"))
            end = b"return;" if start.startswith(b"void") else b"continue;"
            self.assertIn(end, block.split(b"ito_cancel(o);", 1)[1].split(b"}", 1)[0])

    def test_only_current_read_only_responses_may_supply_an_external_ip_vote(self):
        source = rpc(SOURCE)
        self.assertIn(b"bool rpc_manager::ito_valid_vote(msg const& m) const", source)
        vote = source.split(b"bool rpc_manager::ito_valid_vote", 1)[1].split(b"\n}", 1)[0]
        for site in (b'!m_settings.get_bool(settings_pack::dht_read_only)', b'!m.message.dict_find_string("ip")',
                     b'kind != "r" && kind != "e"', b"wire.size() != 16", b"m_transactions.find(",
                     b"i != m_transactions.end()", b"m.addr == i->second.reply->target_ep()",
                     b"i->second.nonce == aux::read_uint64(ptr)", b"!i->second.revoked()"):
            self.assertIn(site, vote)
        self.assertEqual(vote.count(b"aux::read_uint64(ptr)"), 2)
        self.assertNotIn(b"erase", vote)

    def test_drift_consuming_the_observer_before_the_address_check_refuses_projection(self):
        erase = b"i = m_transactions.erase(i);"
        check = b"if (m.addr != i->second->target_ep()) continue;"
        drift = SOURCE.replace(erase, b"").replace(check, erase + b"\n\t\t" + check)
        with self.assertRaisesRegex(ValueError, "RPC"):
            rpc(drift)

    def test_a_missing_changed_or_second_transaction_site_refuses_projection(self):
        for site in (b"#include <cinttypes>", b"m_transactions.equal_range(tid)", b"aux::read_uint16",
                     b"if (m.addr != i->second->target_ep()) continue;", b'm.message.dict_find_string_value("t")',
                     b"tid: %d", b"short-timing out transaction id: %d", b"i->first",
                     b"std::uint16_t(random(0xffff))", b'e["t"] = transaction_id;', b"m_sock_man->send_packet",
                     b"m_transactions.emplace(tid, o)", b"settings_pack::dht_read_only",
                     b"o->reply(m);", b"m_table.node_seen(", b"observer_ptr o = i->second;",
                     b"t.second", b"observer_ptr o)\n{"):
            for drift in (SOURCE.replace(site, b"modified", 1), SOURCE + site):
                with self.subTest(site=site), self.assertRaisesRegex(ValueError, "RPC"):
                    rpc(drift)
        for drift in (SOURCE * 2, rpc(SOURCE), SOURCE[::-1]):
            with self.assertRaisesRegex(ValueError, "RPC"):
                rpc(drift)
