// Outbound tracker peers may use one pinned numeric loopback SOCKS5 service.
// Its logical endpoint belongs to the roster. The underlying TCP socket
// must separately prove the configured first hop, even during negotiation.
#pragma once

#include <libtorrent/peer_connection.hpp>
#include <libtorrent/settings_pack.hpp>
#include <cstdint>
#include <stdexcept>

namespace ito::native::torrent::tracker::proxy {
using sp = lt::settings_pack;
constexpr char loopback[] = "127.0.0.1";

inline void configure(sp& settings, uint16_t port)
{
    if (port && port < 1024) throw std::invalid_argument("invalid proxy port");
    settings.set_int(sp::proxy_type, port ? sp::socks5 : sp::none);
    settings.set_str(sp::proxy_hostname, port ? loopback : "");
    settings.set_int(sp::proxy_port, port);
    settings.set_str(sp::proxy_username, "");
    settings.set_str(sp::proxy_password, "");
    settings.set_bool(sp::proxy_peer_connections, true);
    settings.set_bool(sp::proxy_tracker_connections, true);
    settings.set_bool(sp::proxy_hostnames, false);
    settings.set_bool(sp::proxy_send_host_in_connect, false);
    settings.set_bool(sp::socks5_udp_send_local_ep, false);
}

inline bool matches(sp const& actual, uint16_t port)
{
    if (actual.get_int(sp::proxy_type) != (port ? sp::socks5 : sp::none)
        || actual.get_int(sp::proxy_port) != port
        || actual.get_str(sp::proxy_hostname) != (port ? loopback : "")
        || !actual.get_str(sp::proxy_username).empty()
        || !actual.get_str(sp::proxy_password).empty()
        || !actual.get_bool(sp::proxy_peer_connections)
        || !actual.get_bool(sp::proxy_tracker_connections)
        || actual.get_bool(sp::proxy_hostnames)
        || actual.get_bool(sp::proxy_send_host_in_connect)
        || actual.get_bool(sp::socks5_udp_send_local_ep)) return false;
    if (!port) return true;
    if (port < 1024 || !actual.get_bool(sp::enable_outgoing_tcp)
        || !actual.get_str(sp::listen_interfaces).empty()
        || !actual.get_str(sp::outgoing_interfaces).empty()
        || !actual.get_str(sp::dht_bootstrap_nodes).empty()) return false;
    for (auto key : {sp::enable_incoming_tcp, sp::enable_incoming_utp, sp::enable_outgoing_utp,
                     sp::enable_upnp, sp::enable_natpmp, sp::enable_lsd, sp::enable_dht})
        if (actual.get_bool(key)) return false;
    return true;
}

inline bool matches(lt::peer_connection& peer, uint16_t port)
{
    if (!peer.is_outgoing()) return false;
    auto& socket = peer.get_socket();
    if (!port) return lt::aux::socket_type_idx(socket) == lt::socket_type_t::tcp;
    if (port < 1024) return false;
    auto* tunnel = boost::get<lt::socks5_stream>(&socket);
    if (!tunnel) return false;
    lt::error_code error;
    auto const hop = tunnel->next_layer().remote_endpoint(error);
    if (error) {
        // The stream already has its fixed SOCKS5 type, but asynchronous
        // creation may not have opened or connected the TCP socket yet.
        return peer.is_connecting() && (error == boost::asio::error::not_connected
                                       || error == boost::asio::error::bad_descriptor);
    }
    return hop.port() == port && hop.address() == lt::address_v4::loopback();
}
}
