// This check executes on the session thread before either KRPC send
// callback. Deny unknown observers and re-evaluate the live filters on
// replies, retries and bootstrap packets as well as explicit queries.
#pragma once

#include "../session/public.hpp"
#include <libtorrent/aux_/session_impl.hpp>

namespace ito::native::discovery {
inline bool allowed(libtorrent::dht::dht_observer* source, libtorrent::udp::endpoint const& target)
{
    auto* const session = dynamic_cast<libtorrent::aux::session_impl*>(source);
    auto const ip = target.address();
    return session && session->settings().get_bool(libtorrent::settings_pack::enable_dht)
        && ip.is_v4() && network::public_endpoint(ip.to_v4().to_uint(), target.port())
        && !session->get_ip_filter().access(ip) && !session->get_port_filter().access(target.port());
}
}
