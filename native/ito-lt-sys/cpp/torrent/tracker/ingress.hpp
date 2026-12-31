// The listener only broadens the inbound address filter. Outbound peers
// still require one exact roster entry. Private ranges are opt-in.
#pragma once
#include "ito_lt.h"
#include "listener.hpp"
#include "families.hpp"
#include "../../session/endpoint.hpp"
#include "../../session/network.hpp"

namespace ito::native::torrent::tracker {
inline Listener binding(ito_lt_listener g)
{
    Listener l{g.address, uint16_t(g.port), bool(g.flags & 1), {}};
    std::copy_n(g.ipv6, 16, l.ipv6.begin());
    return l;
}

inline bool valid(ito_lt_listener g, uint32_t protocols)
{
    if (g.port > UINT16_MAX || g.flags > 3 || g.prefix > 30 || !binding(g).valid())
        return false;
    if (!g.port) return !g.interface_index && !g.prefix && !g.flags
        && (protocols & ~uint32_t(ITO_LT_OUTBOUND_IPV6)) <= 31;
    if (protocols > 127) return false;
    if (!g.interface_index) return false;
    if (!(protocols & 64) || ((protocols & 32) && !g.prefix)) return false;
    if (!g.prefix) return true;
    uint32_t const host = UINT32_MAX >> g.prefix;
    uint32_t const first = g.address & ~host;
    uint32_t const last = g.address | host;
    return network::private_ip(first) && network::private_ip(last) && network::private_ip(g.address)
        && first < g.address && g.address < last;
}

inline bool private_peer(ito_lt_endpoint const& peer)
{
    return peer.family == 4 && network::canonical(peer)
        && peer.port >= 1024 && peer.port <= UINT16_MAX
        && network::private_ip(network::decode(peer).to_v4().to_uint());
}

inline bool local_peer(ito_lt_listener g, ito_lt_endpoint const& peer)
{
    if (!g.prefix || g.prefix > 30 || !private_peer(peer)) return false;
    auto const host = UINT32_MAX >> g.prefix;
    auto const address = network::decode(peer).to_v4().to_uint();
    return address != g.address && (g.address & ~host) < address && address < (g.address | host);
}

inline lt::ip_filter incoming_filter(ito_lt_listener g)
{
    auto filter = network::closed_filter();
    if (!g.port) return filter;
    auto const families = PeerFamilies::granted(g);
    if (families.ipv4) network::allow_global(filter, false);
    if (families.ipv6) network::allow_global(filter, true);
    if (families.ipv4 && g.prefix) {
        auto const host = UINT32_MAX >> g.prefix;
        filter.add_rule(lt::address_v4((g.address & ~host) + 1), lt::address_v4((g.address | host) - 1), 0);
        filter.add_rule(lt::address_v4(g.address), lt::address_v4(g.address), lt::ip_filter::blocked);
    }
    return filter;
}
}
