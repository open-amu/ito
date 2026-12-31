"""A delayed KRPC reply must not satisfy a new read at the same endpoint."""

import unittest

from dht_transactions import header, rpc


FIELD = b"std::unordered_multimap<std::uint16_t, observer_ptr> m_transactions;"
SOURCE = b"""
#include <libtorrent/kademlia/rpc_manager.hpp>
#include <cinttypes>
    m_log->log(dht_logger::rpc_manager, "[%u] found transaction [ tid: %d ]"
        , o->algorithm()->id(), i->first);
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
}
    m_log->log(dht_logger::rpc_manager, "[%u] timing out transaction id: %d from: %s"
        , o->algorithm()->id(), i->first
        , print_endpoint(o->target_ep()).c_str());
    m_log->log(dht_logger::rpc_manager, "[%u] short-timing out transaction id: %d from: %s"
        , o->algorithm()->id(), i->first
        , print_endpoint(o->target_ep()).c_str());
bool rpc_manager::invoke(entry& e, udp::endpoint const& target_addr
    , observer_ptr o)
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
    def test_one_nonwrapping_counter_lives_in_each_manager_with_a_full_width_key(self):
        source = b"private:\n" + FIELD
        result = header(source)
        self.assertIn(FIELD.replace(b"uint16_t", b"uint64_t"), result)
        self.assertIn(b"std::uint32_t m_ito_transaction = 0;", result)
        self.assertNotIn(b"static", result)
        for drift in (result, source * 2, source.replace(b"uint16_t", b"uint32_t"),
                      source.replace(b"private:", b"public:"), source + b"m_ito_transaction"):
            with self.assertRaisesRegex(ValueError, "RPC"):
                header(drift)

    def test_only_read_only_requests_spend_serials_and_the_full_id_is_recorded_after_send(self):
        source = rpc(SOURCE)
        send = source[source.index(b"bool rpc_manager::invoke"):]
        order = [b"settings_pack::dht_read_only", b"if (read_only && m_ito_transaction == UINT32_MAX) return false;",
                 b"transaction_id.resize(read_only ? 8 : 2)", b"if (read_only)",
                 b"(std::uint64_t(++m_ito_transaction) << 32) | random(UINT32_MAX)",
                 b"aux::write_uint64(tid, out);", b"else", b"tid = random(0xffff);",
                 b"aux::write_uint16(tid, out);", b'e["t"] = transaction_id;',
                 b'if (read_only) e["ro"] = 1;', b"m_sock_man->send_packet", b"m_transactions.emplace(tid, o)"]
        positions = [send.index(site) for site in order]
        self.assertEqual(positions, sorted(positions))
        self.assertEqual(source.count(b"++m_ito_transaction"), 1)

    def test_invalid_lengths_are_rejected_before_consulting_the_full_id_and_remote(self):
        source = rpc(SOURCE)
        self.assertNotIn(b"std::uint64_t(0xffff)", source)
        order = [b"settings_pack::dht_read_only", b"transaction_id.size() != (read_only ? 8u : 2u)) return false;",
                 b"std::uint64_t const tid = read_only ? aux::read_uint64(ptr) : aux::read_uint16(ptr);",
                 b"m_transactions.equal_range(tid)", b"if (m.addr != i->second->target_ep()) continue;",
                 b"m_transactions.erase(i)"]
        positions = [source.index(site) for site in order]
        self.assertEqual(positions, sorted(positions))
        self.assertEqual(source.count(b'%" PRIu64 "'), 3)
        self.assertIn(b"reply with transaction id size: %d", source)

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
                     b"m_transactions.emplace(tid, o)", b"settings_pack::dht_read_only"):
            for drift in (SOURCE.replace(site, b"modified", 1), SOURCE + site):
                with self.subTest(site=site), self.assertRaisesRegex(ValueError, "RPC"):
                    rpc(drift)
        for drift in (SOURCE * 2, rpc(SOURCE), SOURCE[::-1]):
            with self.assertRaisesRegex(ValueError, "RPC"):
                rpc(drift)
