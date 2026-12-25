// The only network capability is one loopback TCP peer. An unresponsive
// source must not block user motion or turn into an offline submission.
#pragma once

#include "../session/check.hpp"
#include "../session/network.hpp"
#include "../../../cpp/torrent/peer_transport.hpp"
#include "../../../cpp/torrent/policy.hpp"

namespace contract::torrent {
inline void a_single_outbound_tcp_peer_is_the_only_network_capability()
{
    using sp = lt::settings_pack;
    auto const download = ito::native::torrent::admission(nullptr);
    verify(!download.extensions.empty(), "missing outbound payload guard at admission");
    for (uint16_t port : {uint16_t{0}, uint16_t{1}, uint16_t{65535}}) {
        ito::native::ManagedDisk disk;
        ito::native::torrent::PeerTransport network(port);
        auto settings = network.settings(disk, 8);
        verify_closed_settings(settings.settings, settings.ip_filter);
        lt::session backend(std::move(settings));
        network.activate(backend);
        auto const policy = backend.get_settings();
        auto const filter = backend.get_ip_filter();
        verify(!backend.is_listening() && !backend.listen_port() && !backend.is_dht_running(),
               "outbound route gained listener");
        if (port) verify(ito::native::torrent::ReceiveLimits::matches(policy),
                         "single peer escaped receive limits");
        verify(policy.get_int(sp::allowed_fast_set_size) == 0, "offered fast upload slots");
        verify(policy.get_str(sp::listen_interfaces).empty()
               && policy.get_str(sp::dht_bootstrap_nodes).empty(), "unexpected listener");
        for (auto key : {sp::enable_dht, sp::enable_lsd, sp::enable_upnp, sp::enable_natpmp,
                         sp::enable_ip_notifier, sp::enable_incoming_tcp,
                         sp::enable_outgoing_utp, sp::enable_incoming_utp})
            verify(!policy.get_bool(key), "unexpected network capability");
        verify(policy.get_bool(sp::enable_outgoing_tcp) == (port != 0)
               && (!port || (policy.get_str(sp::outgoing_interfaces) == "127.0.0.1"
                             && !policy.get_bool(sp::close_redundant_connections))),
               "outgoing TCP policy");
        for (auto address : {"0.0.0.0", "127.0.0.2", "255.255.255.255", "::", "::1", "::ffff:127.0.0.1"})
            verify(filter.access(lt::make_address(address)) == lt::ip_filter::blocked,
                   "unexpected peer allowed");
        verify(bool(filter.access(lt::make_address("127.0.0.1"))) == !port,
               "loopback policy");
    }
}

inline void reject_managed_transport(uint64_t owner)
{
    ito_lt_transport actual{13, 17, 3};
    verify(ito_lt_torrent_inspect_transport(owner, &actual) == ITO_LT_INVALID
           && actual.connections == 13 && actual.download == 17 && actual.upload == 3
           && ito_lt_torrent_configure_transport(owner, 0, 0, 0) == ITO_LT_INVALID
           && ito_lt_torrent_configure_transport(owner, 1, 1, 1) == ITO_LT_INVALID,
           "a controlled loopback owner accepted general transport");
}

inline uint32_t admit(uint64_t owner, std::string const& uri)
{
    return ito_lt_torrent_load_magnet(owner, reinterpret_cast<uint8_t const*>(uri.data()),
                                      static_cast<uint32_t>(uri.size()));
}

inline void only_exact_topics_can_authorize_metadata()
{
    uint64_t session = 9;
    verify(ito_lt_torrent_open_loopback(1, 1, nullptr) == ITO_LT_INVALID
           && ito_lt_torrent_open_loopback(0, 1, &session) == ITO_LT_INVALID
           && ito_lt_torrent_open_loopback(1025, 1, &session) == ITO_LT_INVALID, "bad queue");
    for (auto port : {0u, 65536u, UINT32_MAX})
        verify(ito_lt_torrent_open_loopback(1, port, &session) == ITO_LT_INVALID && session == 9,
               "unrepresentable port");
    std::string const v1 = "xt=urn:btih:" + std::string(40, '4');
    std::string const v2 = "xt=urn:btmh:1220" + std::string(64, 'a');
    auto const uri = "magnet:?" + v1;
    verify(ito_lt_torrent_open(1, &session) == ITO_LT_OK
           && admit(session, uri) == ITO_LT_INVALID && ito_lt_torrent_start(session) == ITO_LT_INVALID
           && ito_lt_torrent_close(session) == ITO_LT_OK, "offline session gained network rights");
    verify(ito_lt_torrent_open_loopback(1024, 65535, &session) == ITO_LT_OK, "max port denied");
    verify(ito_lt_torrent_load_magnet(session, nullptr, 1) == ITO_LT_INVALID,
           "accepted a null magnet");
    verify(ito_lt_torrent_paused(session, nullptr) == ITO_LT_INVALID,
           "accepted a null pause output");
    verify(ito_lt_torrent_start(session) == ITO_LT_INVALID, "started an empty outbound session");
    std::string const max_uri = uri + std::string(ITO_LT_MAX_MAGNET - uri.size(), '0');
    for (std::string const& invalid : std::vector<std::string>{
             "", "magnet:?", "magnet:?" + v1.substr(1), uri.substr(0, uri.size() - 1),
             "magnet:?xt=urn:btih:" + std::string(40, '0'), uri + "0", uri + "&", uri + "&" + v1,
             uri + "&" + v2 + "&" + v2, uri + "&xt=urn:btmh:1320" + std::string(64, '2'),
             uri.substr(0, uri.size() - 1) + "g", uri + '\0', uri + "&x.pe=127.0.0.1:1234",
             uri + "&tr=http://127.0.0.1", uri + "&ws=http://127.0.0.1", uri + "&so=1-99",
             max_uri, max_uri + "0"})
        verify(admit(session, invalid) == ITO_LT_INVALID, "untrusted magnet admitted");
    uint32_t observed = 3;
    verify(ito_lt_torrent_close(session) == ITO_LT_OK
           && ito_lt_torrent_paused(session, &observed) == ITO_LT_STALE && observed == 3
           && ito_lt_torrent_start(session) == ITO_LT_STALE
           && admit(session, uri) == ITO_LT_STALE && ito_lt_torrent_close(session) == ITO_LT_STALE,
           "stale network command reached a replacement");
    for (auto const& valid : {v1, v2, v1 + "&" + v2, v2 + "&" + v1}) {
        auto const source = "magnet:?" + valid;
        auto const hashes = ito::native::torrent::topics(
            reinterpret_cast<uint8_t const*>(source.data()), static_cast<uint32_t>(source.size()));
        verify(hashes.has_v1() == (valid != v2) && hashes.has_v2() == (valid != v1),
               "exact topic changed");
    }
}
}
