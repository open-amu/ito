// Numeric fixtures only. These grants exercise parsing and filters without
// opening a listener or giving an unpaused torrent any candidate.
#pragma once

#include "../../../cpp/session/endpoint.hpp"

namespace contract::torrent {
inline ito_lt_endpoint wire_v4(uint32_t ip, uint32_t port)
{
    return ito::native::network::encode(lt::address_v4(ip), port);
}

inline ito_lt_listener dual_listener()
{
    return {0xc0a8fd01, 1024, 3, 0, 1, {0x20,1,0x48,0x60,0,1,0,0,0,0,0,0,0,0,0,1}};
}
}
