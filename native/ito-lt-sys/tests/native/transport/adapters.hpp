// Synthesize the linked records returned by GetAdaptersAddresses. No host
// interface or bind is needed to exercise address migration or index drift.
#pragma once

#include "../session/check.hpp"
#include "endpoint.hpp"
#include "../../../cpp/torrent/tracker/listener/adapters.hpp"

namespace contract::listener_test {
template <typename Address>
IP_ADAPTER_UNICAST_ADDRESS unicast(Address& address)
{
    IP_ADAPTER_UNICAST_ADDRESS entry{};
    entry.Length = sizeof(entry);
    entry.DadState = IpDadStatePreferred;
    entry.Address.lpSockaddr = reinterpret_cast<sockaddr*>(&address);
    entry.Address.iSockaddrLength = sizeof(address);
    return entry;
}

inline void adapter_assignments()
{
    using ito::native::torrent::tracker::listener::matches_adapter;
    auto const dual = torrent::dual_listener();
    auto only4 = dual;
    std::fill(std::begin(only4.ipv6), std::end(only4.ipv6), uint8_t{});
    auto only6 = dual;
    only6.address = 0;

    sockaddr_in local4{};
    local4.sin_family = AF_INET;
    local4.sin_addr.s_addr = htonl(dual.address);
    sockaddr_in6 local6{};
    local6.sin6_family = AF_INET6;
    std::memcpy(&local6.sin6_addr, dual.ipv6, sizeof(dual.ipv6));
    auto v4 = unicast(local4);
    auto v6 = unicast(local6);
    v4.Next = &v6;
    IP_ADAPTER_ADDRESSES adapter{};
    adapter.Length = sizeof(adapter);
    adapter.OperStatus = IfOperStatusUp;
    adapter.IfIndex = dual.interface_index;
    adapter.Ipv6IfIndex = dual.interface_index;
    adapter.Flags = IP_ADAPTER_IPV4_ENABLED | IP_ADAPTER_IPV6_ENABLED;
    adapter.FirstUnicastAddress = &v4;
    verify(matches_adapter(&adapter, dual) && matches_adapter(&adapter, only4)
           && matches_adapter(&adapter, only6), "matching unicast assignment rejected");
    auto empty = only4;
    empty.address = 0;
    auto missing = dual;
    missing.interface_index = 0;
    verify(!matches_adapter(nullptr, dual) && !matches_adapter(&adapter, empty)
           && !matches_adapter(&adapter, missing), "missing grant or interface accepted");

    auto changed = adapter;
    changed.Length = offsetof(IP_ADAPTER_ADDRESSES, Ipv6IfIndex);
    verify(!matches_adapter(&changed, dual), "truncated adapter accepted");
    changed = adapter;
    changed.Ipv6IfIndex = 0;
    verify(matches_adapter(&changed, dual), "absent second index rejected");
    changed.Ipv6IfIndex = dual.interface_index + 1;
    verify(!matches_adapter(&changed, dual) && !matches_adapter(&changed, only4),
           "conflicting IPv6 index accepted");
    changed = adapter;
    ++changed.IfIndex;
    verify(!matches_adapter(&changed, only6), "IPv6-only grant ignored the IPv4 index");
    changed = adapter;
    changed.Flags = IP_ADAPTER_IPV4_ENABLED;
    verify(!matches_adapter(&changed, dual) && matches_adapter(&changed, only4),
           "disabled address family accepted");
    changed = adapter;
    changed.OperStatus = IfOperStatusDormant;
    verify(!matches_adapter(&changed, dual), "inactive interface accepted");
    changed.Next = &adapter;
    verify(matches_adapter(&changed, dual), "inactive adapter hid the active assignment");
    changed.OperStatus = IfOperStatusUp;
    ++changed.IfIndex;
    changed.Ipv6IfIndex = changed.IfIndex;
    verify(!matches_adapter(&changed, dual), "ambiguous assignment accepted");
    changed.FirstUnicastAddress = &v6;
    v4.Next = nullptr;
    verify(!matches_adapter(&changed, dual) && matches_adapter(&changed, only4)
           && !matches_adapter(&changed, only6), "addresses migrated across adapters");
    changed.IfIndex = changed.Ipv6IfIndex = dual.interface_index;
    verify(!matches_adapter(&changed, dual), "joined separate adapters sharing one index");
    v4.Next = &v6;

    auto moved = dual;
    moved.ipv6[15] ^= 1;
    verify(!matches_adapter(&adapter, moved), "partial IPv6 address accepted");
    moved = dual;
    moved.address ^= 1;
    verify(!matches_adapter(&adapter, moved), "partial IPv4 address accepted");
    v6.DadState = IpDadStateTentative;
    verify(!matches_adapter(&adapter, dual) && matches_adapter(&adapter, only4),
           "tentative address confirmed the grant");
    v6.DadState = IpDadStatePreferred;
    --v6.Address.iSockaddrLength;
    verify(!matches_adapter(&adapter, dual), "truncated IPv6 address accepted");
    v4.Length = offsetof(IP_ADAPTER_UNICAST_ADDRESS, DadState);
    verify(!matches_adapter(&adapter, only4), "truncated unicast record accepted");
    v4.Length = sizeof(v4);
    v4.Address.lpSockaddr = nullptr;
    verify(!matches_adapter(&adapter, only4), "missing socket address accepted");
}
}
