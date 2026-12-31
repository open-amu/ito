"""Guard KRPC, restrict listeners and keep the system's IPv6 protection."""

from pathlib import Path
import sys

from sources import BRIDGE, ROOT, require

SOURCE = ROOT / BRIDGE / "vendor/libtorrent/src"
TRACKER = SOURCE / "kademlia/dht_tracker.cpp"
LISTENER = SOURCE / "session_impl.cpp"
GUARDED = "ito_dht_tracker.cpp"
SOCKETS = "ito_session_impl.cpp"
UDP = "ito_udp_socket.cpp"
LOOKUPS = "ito_get_peers.cpp"
ANNOUNCEMENTS = "ito_node.cpp"
TRANSACTIONS = "ito_rpc_manager.cpp"
ORIGINALS = {GUARDED: TRACKER, SOCKETS: LISTENER, LOOKUPS: SOURCE / "kademlia/get_peers.cpp",
             ANNOUNCEMENTS: SOURCE / "kademlia/node.cpp",
             TRANSACTIONS: SOURCE / "kademlia/rpc_manager.cpp"}
if sys.platform == "win32":
    ORIGINALS[UDP] = SOURCE / "udp_socket.cpp"


def lookups(source: bytes) -> bytes:
    # Only the regular traversal receives a revocable callback. Refuse
    # obfuscation separately during readback, before the first query.
    header = b"#include <libtorrent/kademlia/get_peers.hpp>"
    invoke = b"bool get_peers::invoke(observer_ptr o)\n{\n\tif (m_done) return false;"
    send = b"return m_node.m_rpc.invoke(e, o->target_ep(), o);"
    regular = source.partition(b"bool obfuscated_get_peers::invoke(")[0]
    require(source.count(header) == source.count(invoke) == regular.count(send) == 1
            and regular.count(b"m_rpc.invoke(") == 1 and regular.index(invoke) < regular.index(send),
            "unexpected DHT lookup dispatch")
    gate = b"""
    auto const* grant = m_data_callback.target<::ito::native::discovery::LookupGrant>();
    if (grant && grant->expired()) return false;"""
    return (source.replace(header, header + b'\n#include "ito_lookup.hpp"')
            .replace(invoke, invoke + gate)
            .replace(send, b"return m_node.m_rpc.invoke(e, o->target_ep(), o, grant ? &grant->permission : nullptr);", 1))


def announcements(source: bytes) -> bytes:
    # Keep the weak permit in both callbacks before moving f. The second
    # RPC still owns the traversal budget after get_peers has finished.
    header = b'#include "libtorrent/kademlia/get_peers.hpp"'
    callback = b"node& node, int const listen_port, sha1_hash const& ih, announce_flags_t const flags)\n\t{"
    send = b"node.m_rpc.invoke(e, p.first.ep(), o);"
    start = (b"void node::announce(sha1_hash const& info_hash, int listen_port, announce_flags_t const flags\n"
             b"\t, std::function<void(std::vector<tcp::endpoint> const&)> f)\n{")
    bind = b"listen_port, info_hash, flags), flags);"
    sites = (header, b"void announce_fun(", callback, b"node.m_rpc.allocate_observer<announce_observer>",
             b'e["q"] = "announce_peer";', b'a["port"] = listen_port;', b"flags & announce::implied_port",
             send, start, b"if (listen_port == 0", b"get_peers(info_hash, std::move(f)",
             b"std::bind(&announce_fun, _1, std::ref(*this)", bind)
    require(all(source.count(site) == 1 for site in sites + (b"node.m_rpc.invoke(", b"void node::announce(",
                                                           b"std::bind(&announce_fun")) and
            all(source.index(a) < source.index(b) for a, b in zip(sites, sites[1:])),
            "unexpected DHT announcement dispatch")
    return (source.replace(header, header + b'\n#include "ito_lookup.hpp"\n#include <optional>')
            .replace(callback, callback.replace(b"flags)", b"""flags
\t\t, std::optional<::ito::native::discovery::LookupGrant> const& grant)""")
                     + b"\n\t\tif (grant && grant->expired()) return;")
            .replace(send, b"""node.m_rpc.invoke(e, p.first.ep(), o, grant ? &grant->permission : nullptr,
\t\t\t\tgrant ? grant->traversal : nullptr);""")
            .replace(start, start + b"""
\tauto const* grant = f.target<::ito::native::discovery::LookupGrant>();
\tif (m_settings.get_bool(settings_pack::dht_read_only)
\t\t&& (!grant || !grant->allows(listen_port) || flags)) return;
\tauto const authorization = grant ? std::make_optional(*grant) : std::nullopt;""")
            .replace(bind, b"listen_port, info_hash, flags, authorization), flags);"))


def filtered(source: bytes) -> bytes:
    header = b'#include "libtorrent/kademlia/dht_tracker.hpp"'
    signature = (b"bool dht_tracker::send_packet(aux::listen_socket_handle const& s, "
                 b"entry& e, udp::endpoint const& addr)\n\t{")
    incoming = (b"bool dht_tracker::incoming_packet(aux::listen_socket_handle const& s\n"
                b"\t\t, udp::endpoint const& ep, span<char const> const buf)\n\t{")
    callbacks = (b"m_send_fun(n->first, addr, m_send_buf, ec, {});",
                 b"m_send_fun(s, addr, m_send_buf, ec, {});")
    dispatch = b"n.second.dht.incoming(s, m);"
    require(source.count(header) == source.count(signature) == source.count(incoming) == 1 and
            source.count(dispatch) == source.count(b".dht.incoming(") == 1 and
            source.index(incoming) < source.index(dispatch) and
            source.count(b"m_send_fun") == 3 and
            all(source.count(site) == 1 and site in source.split(signature)[1] for site in callbacks),
            "unexpected KRPC interception sites")
    # The pinned UDP dispatcher does not apply the session filter to DHT.
    # Consume rejected datagrams here so they cannot reach another protocol.
    receive = b"""
        if (!::ito::native::discovery::allowed(m_log, s, ep)) {
            m_counters.inc_stats_counter(counters::dht_messages_in_dropped);
            return true;
        }"""
    gate = b"""
        if (!::ito::native::discovery::allowed(m_log, s, addr)) {
            m_counters.inc_stats_counter(counters::dht_messages_out_dropped);
            return false;
        }"""
    return (source.replace(header, header + b'\n#include "ito_dht_guard.hpp"')
            .replace(incoming, incoming + receive)
            .replace(dispatch, b"if (n.second.dht.m_rpc.ito_valid_vote(m)) " + dispatch)
            .replace(signature, signature + gate))


# In the pinned session_impl a proxy forces a wildcard UDP listener even
# when listen_interfaces is empty. A proxy session must reach the ordinary
# listener reconciliation with an empty endpoint set so stale sockets close.
PROXY_LISTENER = b"""\t\t// if we don't proxy peer connections, don't apply the special logic for
\t\t// proxies
\t\tif (m_settings.get_int(settings_pack::proxy_type) != settings_pack::none
\t\t\t&& m_settings.get_bool(settings_pack::proxy_peer_connections))
\t\t{
\t\t\t// we will be able to accept incoming connections over UDP. so use
\t\t\t// one of the ports the user specified to use a consistent port
\t\t\t// across sessions. If the user did not specify any ports, pick one
\t\t\t// at random
\t\t\tint const port = m_listen_interfaces.empty()
\t\t\t\t? int(random(63000) + 2000)
\t\t\t\t: m_listen_interfaces.front().port;
\t\t\tlisten_endpoint_t ep(address_v4::any(), port, {}
\t\t\t\t, transport::plaintext, listen_socket_t::proxy);
\t\t\teps.emplace_back(ep);
\t\t}
\t\telse"""


def listeners(source: bytes) -> bytes:
    site = b"interface_to_endpoints(iface, listen_socket_t::accept_incoming, ifs, eps);"
    require(source.count(site) == 1, "unexpected TCP listener setup")
    require(source.count(PROXY_LISTENER) == 1, "unexpected proxy UDP listener setup")
    source = source.replace(PROXY_LISTENER,
                            b"\t\tif (m_settings.get_int(settings_pack::proxy_type) == settings_pack::none)")
    return source.replace(site, b"""interface_to_endpoints(iface,
                    m_settings.get_bool(settings_pack::enable_incoming_tcp)
                        ? listen_socket_t::accept_incoming : listen_socket_flags_t{}, ifs, eps);""")


# Remove the complete Windows block, including reporting on the option
# no longer set. Leave v6_only and exclusive_address_use in place.
PROTECTION = {
    UDP: b"""#ifdef TORRENT_WINDOWS
\t\t// enable Teredo on windows
\t\tm_socket.set_option(v6_protection_level(PROTECTION_LEVEL_UNRESTRICTED), err);
#endif // TORRENT_WINDOWS
""",
    SOCKETS: b"""#ifdef TORRENT_WINDOWS
\t\t\t\t// enable Teredo on windows
\t\t\t\tret->sock->set_option(v6_protection_level(PROTECTION_LEVEL_UNRESTRICTED), err);
#ifndef TORRENT_DISABLE_LOGGING
\t\t\t\tif (err && should_log())
\t\t\t\t{
\t\t\t\t\tsession_log("failed enable IPv6 unrestricted protection level on "
\t\t\t\t\t\t"listen socket: %s", err.message().c_str());
\t\t\t\t}
#endif // TORRENT_DISABLE_LOGGING
#endif // TORRENT_WINDOWS
""",
}


def system_protection(name: str, source: bytes) -> bytes:
    block = PROTECTION[name]
    require(source.count(block) == source.count(b"PROTECTION_LEVEL_UNRESTRICTED") == 1
            and source.count(b"v6_protection_level") == 1 and b"IPV6_PROTECTION_LEVEL" not in source,
            "unexpected IPv6 protection setting")
    return source.replace(block, b"")


def expected(name: str) -> bytes:
    source = ORIGINALS[name].read_bytes()
    if name == ANNOUNCEMENTS:
        return announcements(source)
    if name == LOOKUPS:
        return lookups(source)
    if name == TRANSACTIONS:
        import dht_transactions
        return dht_transactions.rpc(source)
    if name == GUARDED:
        return filtered(source)
    if name == SOCKETS:
        source = listeners(source)
    if sys.platform == "win32":
        return system_protection(name, source)
    return source


def verify_copy(path: Path) -> None:
    require(not path.is_symlink() and path.read_bytes() == expected(path.name),
            "modified discovery adapter")


if __name__ == "__main__":
    for name in ORIGINALS:
        target = Path(sys.argv[1]) / name
        require(not target.is_symlink(), "unexpected discovery output link")
        body = expected(name)
        if not target.exists() or target.read_bytes() != body:
            temporary = target.with_suffix(".new")
            with temporary.open("xb") as stream:
                stream.write(body)
            temporary.replace(target)
