// A NAT address is only a local source. Read-only discovery may use it
// for routing lookups, never for announcements or remote destinations.
#pragma once

#include "../session/endpoint.hpp"

namespace ito::native::discovery {
inline bool may_bind(lt::address const& local, bool read_only)
{
    if (network::public_endpoint(local, 1024)) return true;
    if (!read_only || !local.is_v4()) return false;
    auto const ip = local.to_v4().to_uint();
    return network::private_ip(ip) || network::shared_ipv4.contains(ip);
}
}
