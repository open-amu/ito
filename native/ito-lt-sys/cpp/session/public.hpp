// The managed IPv4 boundary is shared by peer admission, the DHT
// session filter and the final KRPC send site, including replies.
#pragma once

#include <cstdint>

namespace ito::native::network {
inline bool private_ip(uint32_t ip) noexcept
{
    return ip >> 24 == 10 || ip >> 20 == 0xac1 || ip >> 16 == 0xc0a8;
}

struct Prefix {
    uint32_t address;
    unsigned length;
    bool contains(uint32_t ip) const noexcept
    {
        return (ip >> (32 - length)) == (address >> (32 - length));
    }
};
inline constexpr Prefix shared_ipv4{0x64400000, 10}; // RFC 6598
inline constexpr Prefix denied[] = {
    {0x00000000, 8}, {0x0a000000, 8}, shared_ipv4, {0x7f000000, 8},
    {0xa9fe0000, 16}, {0xac100000, 12}, {0xc0000000, 24}, {0xc0000200, 24},
    {0xc0586300, 24}, {0xc0a80000, 16}, {0xc6120000, 15}, {0xc6336400, 24},
    {0xcb007100, 24}, {0xe0000000, 4}, {0xf0000000, 4}
};

inline bool public_endpoint(uint32_t ip, uint32_t port) noexcept
{
    if (port < 1024 || port > UINT16_MAX) return false;
    if (ip == 0xc0000009 || ip == 0xc000000a) return true;
    for (auto const& prefix : denied)
        if (prefix.contains(ip)) return false;
    return true;
}
}
