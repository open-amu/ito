// The listener only broadens the inbound address filter. Outbound peers
// still require one exact roster entry. Private ranges are opt-in.
#pragma once
#include "ito_lt.h"
#include "listener.hpp"
#include "../../session/network.hpp"

namespace ito::native::torrent::tracker {
inline Listener binding(ito_lt_listener g)
{
    Listener l{g.address, uint16_t(g.port), bool(g.flags & 1), {}};
    std::copy_n(g.ipv6, 16, l.ipv6.begin());
    return l;
}

inline bool private_ip(uint32_t ip)
{
    return ip >> 24 == 10 || ip >> 20 == 0xac1 || ip >> 16 == 0xc0a8;
}

inline bool valid(ito_lt_listener g, uint32_t protocols)
{
    if (g.port > UINT16_MAX || g.flags > 3 || g.prefix > 30 || !binding(g).valid())
        return false;
    if (!g.port) return !g.interface_index && !g.prefix && !g.flags && protocols <= 31;
    if (!g.interface_index) return false;
    if (!(protocols & 64) || ((protocols & 32) && !g.prefix)) return false;
    if (!g.prefix) return true;
    uint32_t const host = UINT32_MAX >> g.prefix;
    uint32_t const first = g.address & ~host;
    uint32_t const last = g.address | host;
    return private_ip(first) && private_ip(last) && private_ip(g.address)
        && first < g.address && g.address < last;
}

inline bool local_peer(ito_lt_listener g, ito_lt_endpoint peer)
{
    if (!g.prefix || g.prefix > 30 || peer.port < 1024 || peer.port > UINT16_MAX)
        return false;
    auto const host = UINT32_MAX >> g.prefix;
    return peer.address != g.address && private_ip(peer.address)
        && (g.address & ~host) < peer.address && peer.address < (g.address | host);
}

inline lt::ip_filter incoming_filter(ito_lt_listener g)
{
    auto filter = network::closed_filter();
    if (!g.port) return filter;
    auto v4 = [&](uint32_t first, uint32_t last, uint32_t flag) {
        filter.add_rule(lt::address_v4(first), lt::address_v4(last), flag);
    };
    v4(0, UINT32_MAX, 0);
    for (auto prefix : network::denied)
        v4(prefix.address, prefix.address | (UINT32_MAX >> prefix.length), lt::ip_filter::blocked);
    v4(0xc0000009, 0xc000000a, 0);
    if (g.prefix) {
        auto const host = UINT32_MAX >> g.prefix;
        v4((g.address & ~host) + 1, (g.address | host) - 1, 0);
        v4(g.address, g.address, lt::ip_filter::blocked);
    }
    if (binding(g).ipv6 == std::array<uint8_t, 16>{}) return filter;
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
    return filter;
}
}
