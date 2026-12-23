// Resolve the current session's own filters on its network thread. Every
// KRPC query and response must pass this before either send callback.
#pragma once

#include <libtorrent/aux_/session_impl.hpp>

namespace ito::discovery {
inline bool allow(libtorrent::dht::dht_observer* source, libtorrent::udp::endpoint const& target)
{
    auto* const session = dynamic_cast<libtorrent::aux::session_impl*>(source);
    return session && !session->get_ip_filter().access(target.address())
        && !session->get_port_filter().access(target.port());
}
}
