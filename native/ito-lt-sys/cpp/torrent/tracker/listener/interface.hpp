// An address can migrate while a descriptor remains bound. Require both
// addresses on the exact host interface at installation and every receipt.
#pragma once

#include "ito_lt.h"
#include <libtorrent/session.hpp>
#if defined(_WIN32)
#include "adapters.hpp"
#else
#include <libtorrent/enum_net.hpp>
#include <array>
#include <algorithm>
#include <net/if.h>
#endif

namespace ito::native::torrent::tracker::listener {
inline bool assigned(lt::session& session, ito_lt_listener const& grant)
{
    if (!grant.port) return !grant.interface_index;
#if defined(_WIN32)
    (void)session;
    return assigned_on_windows(grant);
#else
    std::array<uint8_t,16> ipv6{};
    std::copy_n(grant.ipv6, ipv6.size(), ipv6.begin());
    bool v4 = !grant.address;
    bool v6 = ipv6 == std::array<uint8_t,16>{};
    lt::error_code error;
    auto const devices = lt::enum_net_interfaces(session.get_context(), error);
    if (error || !grant.interface_index || (v4 && v6)) return false;
    for (auto const& iface : devices) {
        if (!(iface.flags & lt::if_flags::up) || !iface.preferred) continue;
        auto const ip = iface.interface_address;
        bool const is4 = ip == lt::address_v4(grant.address);
        bool const is6 = ip.is_v6() && ip.to_v6().to_bytes() == ipv6;
        if (!is4 && !is6) continue;
        if (::if_nametoindex(iface.name) != grant.interface_index) return false;
        v4 = v4 || is4;
        v6 = v6 || is6;
    }
    return v4 && v6;
#endif
}
}
