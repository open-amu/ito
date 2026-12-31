// Without a listener only direct TCP may add IPv6 to the IPv4 default.
// An explicit listener fixes both directions to its own address families.
#pragma once

#include "ito_lt.h"
#include <algorithm>

namespace ito::native::torrent::tracker {
struct PeerFamilies {
    bool ipv4;
    bool ipv6;

    static PeerFamilies granted(ito_lt_listener const& listener, bool outbound_ipv6 = false)
    {
        if (!listener.port) return {true, outbound_ipv6};
        return {listener.address != 0, std::any_of(listener.ipv6, listener.ipv6 + 16,
                                                  [](uint8_t octet) { return octet != 0; })};
    }

    bool operator==(PeerFamilies other) const { return ipv4 == other.ipv4 && ipv6 == other.ipv6; }
    bool allows(bool v6) const { return v6 ? ipv6 : ipv4; }
    bool enabled() const { return ipv4 || ipv6; }
};
}
