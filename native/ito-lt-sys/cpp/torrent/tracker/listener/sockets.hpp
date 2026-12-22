// The pinned backend pairs every TCP listener with a UDP socket even
// without uTP. Verify both kernel endpoints and every associated mapper.
#pragma once

#include <libtorrent/aux_/session_impl.hpp>
#include <cstdint>

namespace ito::native::torrent::tracker::listener {
inline bool exact(lt::aux::listen_socket_t const& socket, lt::tcp::endpoint const& expected)
{
    if (!socket.sock || !socket.udp_sock || socket.natpmp_mapper || socket.upnp_mapper
        || socket.lsd || socket.flags != lt::aux::listen_socket_t::accept_incoming
        || socket.original_port != expected.port() || socket.local_endpoint != expected)
        return false;
    for (auto const* mappings : {&socket.tcp_port_mapping, &socket.udp_port_mapping})
        for (auto const& entry : *mappings)
            if (entry.mapping != lt::port_mapping_t{-1} || entry.port) return false;
    lt::error_code error;
    if (socket.sock->local_endpoint(error) != expected || error) return false;
    auto const physical = socket.udp_sock->sock.local_endpoint(error);
    return !error && physical.address() == expected.address() && physical.port() == expected.port()
        && socket.udp_sock->sock.local_port() == expected.port();
}

inline bool sockets(lt::aux::session_impl& session, lt::address_v4 v4, lt::address_v6 v6, uint16_t port)
{
    bool want_v4 = !v4.is_unspecified();
    bool want_v6 = !v6.is_unspecified();
    if (bool(port) != (want_v4 || want_v6)) return false;
    bool valid = true;
    session.for_each_listen_socket([&](lt::aux::listen_socket_handle const& handle) {
        auto const* socket = handle.get();
        if (!socket || handle.is_ssl()) valid = false;
        else if (want_v4 && exact(*socket, {v4, port})) want_v4 = false;
        else if (want_v6 && exact(*socket, {v6, port})) want_v6 = false;
        else valid = false;
    });
    return valid && !want_v4 && !want_v6;
}
}
