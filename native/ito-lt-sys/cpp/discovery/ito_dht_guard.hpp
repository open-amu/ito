// Check both directions before parsing KRPC or invoking a send callback.
// Even an unsolicited reply can influence the observed external address.
#pragma once

#include "authority.hpp"
#include <libtorrent/aux_/session_impl.hpp>

namespace ito::native::discovery {
inline bool allowed(libtorrent::dht::dht_observer* source,
                    libtorrent::aux::listen_socket_handle const& socket,
                    libtorrent::udp::endpoint const& remote)
{
    auto* const session = dynamic_cast<libtorrent::aux::session_impl*>(source);
    if (!session || !socket || !session->settings().get_bool(lt::settings_pack::enable_dht))
        return false;
    auto const local = socket.get_local_endpoint().address();
    auto const read_only = session->settings().get_bool(lt::settings_pack::dht_read_only);
    auto const ip = remote.address();
    // The immutable bind already excluded NAT sources for announcing clients.
    return may_bind(local, read_only ? ITO_DHT_READ_ONLY : ITO_DHT_NODE) && local.is_v6() == ip.is_v6()
        && network::public_endpoint(ip, remote.port())
        && !session->get_ip_filter().access(ip) && !session->get_port_filter().access(remote.port());
}
}
