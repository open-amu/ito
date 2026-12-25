// Windows adapter names from libtorrent are GUIDs, not interface names.
// Match a fresh unicast snapshot against the numeric grant instead.
#pragma once

#include "ito_lt.h"
#include <winsock2.h>
#include <ws2tcpip.h>
#include <iphlpapi.h>
#include <algorithm>
#include <cstddef>
#include <cstring>
#include <iterator>
#include <vector>

namespace ito::native::torrent::tracker::listener {
inline bool matches_adapter(IP_ADAPTER_ADDRESSES const* first, ito_lt_listener const& grant)
{
    bool const want4 = grant.address != 0;
    bool const want6 = std::any_of(std::begin(grant.ipv6), std::end(grant.ipv6),
        [](uint8_t byte) { return byte != 0; });
    if (!grant.interface_index || (!want4 && !want6)) return false;

    bool found = false;
    for (auto const* adapter = first; adapter; adapter = adapter->Next) {
        if (adapter->Length < offsetof(IP_ADAPTER_ADDRESSES, Ipv6IfIndex)
                              + sizeof(adapter->Ipv6IfIndex)) return false;
        if (adapter->OperStatus != IfOperStatusUp) continue;
        bool v4 = false;
        bool v6 = false;
        for (auto const* item = adapter->FirstUnicastAddress; item; item = item->Next) {
            if (item->Length < offsetof(IP_ADAPTER_UNICAST_ADDRESS, DadState)
                               + sizeof(item->DadState)) return false;
            if (item->DadState != IpDadStatePreferred) continue;
            auto const* address = item->Address.lpSockaddr;
            int const size = item->Address.iSockaddrLength;
            if (!address || size < int(sizeof(address->sa_family))) return false;
            if (address->sa_family == AF_INET && want4 && (adapter->Flags & IP_ADAPTER_IPV4_ENABLED)) {
                sockaddr_in local{};
                if (size < int(sizeof(local))) return false;
                std::memcpy(&local, address, sizeof(local));
                v4 = v4 || ntohl(local.sin_addr.s_addr) == grant.address;
            }
            if (address->sa_family == AF_INET6 && want6 && (adapter->Flags & IP_ADAPTER_IPV6_ENABLED)) {
                sockaddr_in6 local{};
                if (size < int(sizeof(local))) return false;
                std::memcpy(&local, address, sizeof(local));
                v6 = v6 || std::memcmp(&local.sin6_addr, grant.ipv6, sizeof(grant.ipv6)) == 0;
            }
        }
        if (!v4 && !v6) continue;
        // Never join two partial adapters or accept a second owner of a
        // granted address. The ABI carries only one index for both families.
        if (found || want4 != v4 || want6 != v6 || adapter->IfIndex != grant.interface_index
            || (adapter->Ipv6IfIndex && adapter->Ipv6IfIndex != grant.interface_index)) return false;
        found = true;
    }
    return found;
}

inline bool assigned_on_windows(ito_lt_listener const& grant)
{
    constexpr ULONG flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER | GAA_FLAG_SKIP_FRIENDLY_NAME;
    // The API returns pointers into this aligned allocation. Consume them
    // synchronously and bound retries if addresses change during enumeration.
    ULONG bytes = 15 * 1024;
    constexpr ULONG capacity = 4 * 1024 * 1024;
    for (int attempt = 0; attempt < 3 && bytes <= capacity; ++attempt) {
        constexpr auto unit = sizeof(IP_ADAPTER_ADDRESSES);
        std::vector<IP_ADAPTER_ADDRESSES> table(1 + (bytes - 1) / unit);
        ULONG needed = bytes;
        auto const result = GetAdaptersAddresses(AF_UNSPEC, flags, nullptr, table.data(), &needed);
        if (result == NO_ERROR) return matches_adapter(table.data(), grant);
        if (result != ERROR_BUFFER_OVERFLOW || needed <= bytes) return false;
        bytes = needed;
    }
    return false;
}
}
