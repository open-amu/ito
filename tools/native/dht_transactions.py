"""Keep delayed replies distinct across the lifetime of a read-only DHT node."""

from sources import require


def header(source: bytes) -> bytes:
    # The lifetime of the serial must match the node's transaction table.
    field = b"std::unordered_multimap<std::uint16_t, observer_ptr> m_transactions;"
    access = [line.strip() for line in source.partition(field)[0].splitlines()
              if line.strip() in {b"public:", b"protected:", b"private:"}]
    require(source.count(field) == source.count(b"m_transactions") == 1
            and access and access[-1] == b"private:" and b"m_ito_transaction" not in source,
            "unexpected DHT RPC manager layout")
    return source.replace(field, b"""std::unordered_multimap<std::uint64_t, observer_ptr> m_transactions;
\tstd::uint32_t m_ito_transaction = 0;""")


INCOMING = b"""auto transaction_id = m.message.dict_find_string_value("t");
\tif (transaction_id.empty()) return false;

\tauto ptr = transaction_id.begin();
\tstd::uint16_t const tid = transaction_id.size() != 2 ? std::uint64_t(0xffff) : aux::read_uint16(ptr);"""

MATCH = b"""auto range = m_transactions.equal_range(tid);
\tfor (auto i = range.first; i != range.second; ++i)
\t{
\t\tif (m.addr != i->second->target_ep()) continue;
\t\to = i->second;
\t\ti = m_transactions.erase(i);
\t\tbreak;
\t}"""

OUTGOING = b"""std::string transaction_id;
\ttransaction_id.resize(2);
\tchar* out = &transaction_id[0];
\tstd::uint16_t const tid = std::uint16_t(random(0xffff));
\taux::write_uint16(tid, out);
\te["t"] = transaction_id;"""

READ_ONLY = b'if (m_settings.get_bool(settings_pack::dht_read_only)) e["ro"] = 1;'


def rpc(source: bytes) -> bytes:
    # The peer identity is checked after the complete wire key and before
    # consuming the observer. Keep the upstream multimap for legacy sends.
    sites = (b"#include <libtorrent/kademlia/rpc_manager.hpp>", b"#include <cinttypes>",
             b"bool rpc_manager::incoming(", INCOMING, MATCH, b"bool rpc_manager::invoke(",
             OUTGOING, READ_ONLY, b"m_sock_man->send_packet", b"m_transactions.emplace(tid, o)")
    require(all(source.count(site) == 1 for site in sites) and
            all(source.index(a) < source.index(b) for a, b in zip(sites, sites[1:])) and
            all(source.count(site) == 1 for site in (
                b'm.message.dict_find_string_value("t")', b"aux::read_uint16", b"m_transactions.equal_range(tid)",
                b"if (m.addr != i->second->target_ep()) continue;", b"std::uint16_t(random(0xffff))",
                b'e["t"] = transaction_id;', b"settings_pack::dht_read_only")),
            "unexpected DHT RPC transaction handling")
    require(source.count(b"i->first") == 3 and source.count(b"tid: %d") == 1 and
            source.count(b"timing out transaction id: %d") == 2 and
            source.count(b"short-timing out transaction id: %d") == 1 and
            source.count(b"reply with transaction id: %d") == 1,
            "unexpected DHT RPC log format")
    # Never map an invalid length to a real key. Keep the two-byte
    # non-read-only protocol isolated from the eight-byte lookup protocol.
    source = source.replace(INCOMING, b"""auto transaction_id = m.message.dict_find_string_value("t");
\tbool const read_only = m_settings.get_bool(settings_pack::dht_read_only);
\tif (transaction_id.size() != (read_only ? 8u : 2u)) return false;

\tauto ptr = transaction_id.begin();
\tstd::uint64_t const tid = read_only ? aux::read_uint64(ptr) : aux::read_uint16(ptr);""")
    # Spend one serial even on a failed send. Exhaustion cannot wrap to
    # another observer at the same address.
    source = source.replace(OUTGOING, b"""bool const read_only = m_settings.get_bool(settings_pack::dht_read_only);
\tif (read_only && m_ito_transaction == UINT32_MAX) return false;
\tstd::string transaction_id;
\ttransaction_id.resize(read_only ? 8 : 2);
\tchar* out = &transaction_id[0];
\tstd::uint64_t tid;
\tif (read_only)
\t{
\t\ttid = (std::uint64_t(++m_ito_transaction) << 32) | random(UINT32_MAX);
\t\taux::write_uint64(tid, out);
\t}
\telse
\t{
\t\ttid = random(0xffff);
\t\taux::write_uint16(tid, out);
\t}
\te["t"] = transaction_id;""")
    return (source.replace(READ_ONLY, b'if (read_only) e["ro"] = 1;')
            .replace(b"tid: %d", b'tid: %" PRIu64 "')
            .replace(b"timing out transaction id: %d", b'timing out transaction id: %" PRIu64 "')
            .replace(b"reply with transaction id: %d", b"reply with transaction id size: %d"))
