// One numeric encoding and one address policy for outbound candidates,
// inbound filters and DHT packets. An absent family never means wildcard.
#pragma once

#include "../../include/ito_lt.h"
#include "public.hpp"
#include <libtorrent/ip_filter.hpp>
#include <algorithm>
#include <stdexcept>

namespace ito::native::network {
inline bool canonical(ito_lt_endpoint const& peer)
{
    return peer.port <= UINT16_MAX && (peer.family == 6 || (peer.family == 4
        && std::all_of(peer.address + 4, peer.address + 16, [](uint8_t b) { return b == 0; })));
}

inline lt::address decode(ito_lt_endpoint const& peer)
{
    if (!canonical(peer)) throw std::invalid_argument("invalid endpoint");
    if (peer.family == 4) {
        lt::address_v4::bytes_type address{};
        std::copy_n(peer.address, address.size(), address.begin());
        return lt::address_v4(address);
    }
    lt::address_v6::bytes_type address{};
    std::copy_n(peer.address, address.size(), address.begin());
    return lt::address_v6(address);
}

inline ito_lt_endpoint encode(lt::address const& ip, uint32_t port)
{
    ito_lt_endpoint result{ip.is_v4() ? 4u : 6u, {}, port};
    if (ip.is_v4()) {
        auto const address = ip.to_v4().to_bytes();
        std::copy(address.begin(), address.end(), result.address);
    } else {
        if (ip.to_v6().scope_id()) throw std::invalid_argument("scoped peer");
        auto const address = ip.to_v6().to_bytes();
        std::copy(address.begin(), address.end(), result.address);
    }
    return result;
}

// Start with a closed filter. Each call opens only the specified family.
inline void allow_global(lt::ip_filter& filter, bool ipv6)
{
    if (!ipv6) {
        filter.add_rule(lt::address_v4(0), lt::address_v4(UINT32_MAX), 0);
        for (auto prefix : denied) {
            auto const last = prefix.address | (UINT32_MAX >> prefix.length);
            filter.add_rule(lt::address_v4(prefix.address), lt::address_v4(last), lt::ip_filter::blocked);
        }
        filter.add_rule(lt::address_v4(0xc0000009), lt::address_v4(0xc000000a), 0);
        return;
    }
    auto v6 = [&](char const* first, char const* last, uint32_t flag = 0) {
        filter.add_rule(lt::make_address(first), lt::make_address(last), flag);
    };
    v6("2000::", "3fff:ffff:ffff:ffff:ffff:ffff:ffff:ffff");
    v6("2001::", "2001:1ff:ffff:ffff:ffff:ffff:ffff:ffff", lt::ip_filter::blocked);
    v6("2001:1::1", "2001:1::3");
    v6("2001:3::", "2001:3:ffff:ffff:ffff:ffff:ffff:ffff");
    v6("2001:4:112::", "2001:4:112:ffff:ffff:ffff:ffff:ffff");
    v6("2001:20::", "2001:3f:ffff:ffff:ffff:ffff:ffff:ffff");
    v6("2001:db8::", "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff", lt::ip_filter::blocked);
    v6("2002::", "2002:ffff:ffff:ffff:ffff:ffff:ffff:ffff", lt::ip_filter::blocked);
    v6("3fff::", "3fff:fff:ffff:ffff:ffff:ffff:ffff:ffff", lt::ip_filter::blocked);
}

inline bool public_endpoint(lt::address const& ip, uint32_t port)
{
    if (ip.is_v4()) return public_endpoint(ip.to_v4().to_uint(), port);
    if (port < 1024 || port > UINT16_MAX || ip.to_v6().scope_id()) return false;
    static auto const global = [] {
        lt::ip_filter filter;
        filter.add_rule(lt::make_address("::"), lt::make_address("ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
                        lt::ip_filter::blocked);
        allow_global(filter, true);
        return filter;
    }();
    return !global.access(ip);
}
}
