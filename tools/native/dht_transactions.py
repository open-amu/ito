"""Keep delayed replies distinct across the lifetime of a read-only DHT node."""

from sources import require


def header(source: bytes) -> bytes:
    # The lifetime of the serial must match the node's transaction table.
    field = b"std::unordered_multimap<std::uint16_t, observer_ptr> m_transactions;"
    invoke = b"bool invoke(entry& e, udp::endpoint const& target\n\t\t, observer_ptr o);"
    access = [line.strip() for line in source.partition(field)[0].splitlines()
              if line.strip() in {b"public:", b"protected:", b"private:"}]
    require(source.count(invoke) == source.count(field) == source.count(b"m_transactions") == 1
            and source.index(invoke) < source.index(field) and access and access[-1] == b"private:"
            and b"m_ito_transaction" not in source and b"ito_request" not in source,
            "unexpected DHT RPC manager layout")
    source = source.replace(invoke, b"bool ito_valid_vote(msg const& m) const;\n\t"
                            + invoke[:-2] + b", std::weak_ptr<void> const* grant = nullptr"
                            + b"\n\t\t, std::shared_ptr<void> traversal = {});")
    return source.replace(field, b"""struct ito_request {
\t\tobserver_ptr reply;
\t\tstd::uint64_t nonce;
\t\tstd::weak_ptr<void> permission;
\t\tbool guarded;
\t\tstd::shared_ptr<void> traversal;
\t\tbool revoked() const noexcept { return guarded && permission.expired(); }
\t};
\tstd::unordered_multimap<std::uint64_t, ito_request> m_transactions;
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
INVOKE = b"bool rpc_manager::invoke(entry& e, udp::endpoint const& target_addr\n\t, observer_ptr o)"
UNREACHABLE = b"void rpc_manager::unreachable(udp::endpoint const& ep)"
TICK = b"time_duration rpc_manager::tick()"
OBSERVER = b"observer_ptr o = i->second;"

# node::incoming takes an external IP vote before it delivers the RPC.
# Check any vote without consuming the transaction needed by incoming().
VOTE = b"""bool rpc_manager::ito_valid_vote(msg const& m) const
{
\tif (!m_settings.get_bool(settings_pack::dht_read_only) || !m.message.dict_find_string("ip")) return true;
\tauto const kind = m.message.dict_find_string_value("y");
\tif (kind != "r" && kind != "e") return false;
\tauto const wire = m.message.dict_find_string_value("t");
\tif (wire.size() != 16) return false;
\tauto ptr = wire.begin();
\tauto const i = m_transactions.find(aux::read_uint64(ptr));
\treturn i != m_transactions.end() && m.addr == i->second.reply->target_ep()
\t\t&& i->second.nonce == aux::read_uint64(ptr) && !i->second.revoked()
\t\t&& !(i->second.reply->flags & observer::flag_done);
}

"""


def observers(source: bytes) -> bytes:
    # Every sent observer must still terminate. Abort suppresses continuation
    # and flag_no_id keeps cancellation out of the node's failure count.
    require(source.count(b"t.second") == 5 and source.count(b"i->second") == 6
            and source.count(OBSERVER) == 2 and source.index(UNREACHABLE) < source.index(OBSERVER)
            < source.index(MATCH) < source.index(TICK) < source.rindex(OBSERVER) < source.index(INVOKE),
            "unexpected DHT RPC observer access")
    source = source.replace(UNREACHABLE, b"""static void ito_cancel(observer_ptr const& o)
{
\to->flags |= observer::flag_no_id;
\to->abort();
}

""" + UNREACHABLE)
    check = OBSERVER + b"""
\t\tif (i->second.revoked())
\t\t{
\t\t\ti = m_transactions.erase(i);
\t\t\tito_cancel(o);
\t\t\tcontinue;
\t\t}"""
    # A single unreachable event must consume at most one transaction.
    source = source.replace(OBSERVER, check.replace(b"continue;", b"return;"), 1)
    source = source[:source.index(TICK)] + source[source.index(TICK):].replace(OBSERVER, check)
    matched = b"""if (nonce != i->second.nonce) continue;
\t\to = i->second;
\t\tbool const revoked = i->second.revoked();
\t\ti = m_transactions.erase(i);
\t\tif (revoked)
\t\t{
\t\t\tito_cancel(o);
\t\t\treturn false;
\t\t}"""
    source = source.replace(b"o = i->second;\n\t\ti = m_transactions.erase(i);", matched)
    return (source.replace(b"t.second", b"t.second.reply")
            .replace(b"i->second->", b"i->second.reply->")
            .replace(b"i->second;", b"i->second.reply;")
            .replace(b"i->second);", b"i->second.reply);"))


def rpc(source: bytes) -> bytes:
    # Both the complete wire key and remote precede observer consumption.
    # Keep the upstream multimap for legacy sends.
    sites = (b"#include <libtorrent/kademlia/rpc_manager.hpp>", b"#include <cinttypes>",
             UNREACHABLE, b"bool rpc_manager::incoming(", INCOMING, MATCH, b"o->reply(m);",
             b"m_table.node_seen(", TICK, INVOKE,
             OUTGOING, READ_ONLY, b"m_sock_man->send_packet", b"m_transactions.emplace(tid, o)")
    require(all(source.count(site) == 1 for site in sites) and
            all(source.index(a) < source.index(b) for a, b in zip(sites, sites[1:])) and
            all(source.count(site) == 1 for site in (
                b'm.message.dict_find_string_value("t")', b"aux::read_uint16", b"m_transactions.equal_range(tid)",
                b"if (m.addr != i->second->target_ep()) continue;", b"std::uint16_t(random(0xffff))",
                b'e["t"] = transaction_id;', b"settings_pack::dht_read_only", b"observer_ptr o)\n{")),
            "unexpected DHT RPC transaction handling")
    require(source.count(b"i->first") == 3 and source.count(b"tid: %d") == 1 and
            source.count(b"timing out transaction id: %d") == 2 and
            source.count(b"short-timing out transaction id: %d") == 1 and
            source.count(b"reply with transaction id: %d") == 1,
            "unexpected DHT RPC log format")
    source = observers(source)
    source = source.replace(UNREACHABLE, VOTE + UNREACHABLE)
    source = source.replace(INVOKE, INVOKE[:-1] + b", std::weak_ptr<void> const* grant"
                            + b"\n\t, std::shared_ptr<void> traversal)")
    # Never map an invalid length to a real key. Only nodes keep two bytes.
    source = source.replace(INCOMING, b"""auto transaction_id = m.message.dict_find_string_value("t");
\tbool const read_only = m_settings.get_bool(settings_pack::dht_read_only);
\tif (transaction_id.size() != (read_only ? 16u : 2u)) return false;

\tauto ptr = transaction_id.begin();
\tstd::uint64_t const tid = read_only ? aux::read_uint64(ptr) : aux::read_uint16(ptr);
\tstd::uint64_t const nonce = read_only ? aux::read_uint64(ptr) : 0;""")
    # Spend one serial even on a failed send. Exhaustion cannot wrap to
    # another observer. Fresh 96 random bits separate restarts on one port
    # without putting a stable manager identifier on the wire.
    source = source.replace(OUTGOING, b"""bool const read_only = m_settings.get_bool(settings_pack::dht_read_only);
\tif (read_only && m_ito_transaction == UINT32_MAX) return false;
\tstd::string transaction_id;
\ttransaction_id.resize(read_only ? 16 : 2);
\tchar* out = &transaction_id[0];
\tstd::uint64_t tid;
\tstd::uint64_t nonce = 0;
\tif (read_only)
\t{
\t\ttid = (std::uint64_t(++m_ito_transaction) << 32) | random(UINT32_MAX);
\t\taux::write_uint64(tid, out);
\t\tnonce = std::uint64_t(random(UINT32_MAX)) << 32;
\t\tnonce |= random(UINT32_MAX);
\t\taux::write_uint64(nonce, out);
\t}
\telse
\t{
\t\ttid = random(0xffff);
\t\taux::write_uint16(tid, out);
\t}
\te["t"] = transaction_id;""")
    return (source.replace(READ_ONLY, b'if (read_only) e["ro"] = 1;')
            .replace(b"m_transactions.emplace(tid, o)", b"""m_transactions.emplace(tid,
\t\t\tito_request{o, nonce, grant ? *grant : std::weak_ptr<void>{}, grant != nullptr, std::move(traversal)})""")
            .replace(b"tid: %d", b'tid: %" PRIu64 "')
            .replace(b"timing out transaction id: %d", b'timing out transaction id: %" PRIu64 "')
            .replace(b"reply with transaction id: %d", b"reply with transaction id size: %d"))
