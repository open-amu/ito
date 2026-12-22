// The public-address predicate authorizes no family by itself. Mixed input
// is atomic and a listener cannot open wildcard routes in the other family.
#pragma once

#include "../torrent/fixture.hpp"
#include "endpoint.hpp"
#include "../../../cpp/torrent/tracker/roster.hpp"

namespace contract::torrent {
inline void invalid_encodings_never_reach_a_retired_owner()
{
    using ito::native::network::encode;
    auto const session = open_session(128);
    verify(ito_lt_torrent_close(session) == ITO_LT_OK, "retire owner");
    auto const ip = lt::make_address("2001:4860::3");
    auto rejected = [&](ito_lt_endpoint candidate) {
        verify(!ito_lt_tracker_peer_allowed(candidate)
               && ito_lt_torrent_connect_peers(session, 1, &candidate, 1) == ITO_LT_INVALID,
               "invalid endpoint passed first gate");
    };
    for (auto port : {0u, 80u, 1023u, 65536u, UINT32_MAX}) rejected(encode(ip, port));
    for (auto family : {0u, 1u, 5u, 7u, 260u, UINT32_MAX}) {
        auto candidate = wire_v4(0x0b000001, 1234);
        candidate.family = family;
        rejected(candidate);
    }
    for (auto offset : {4, 15}) {
        auto candidate = wire_v4(0x0b000001, 1234);
        candidate.address[offset] = 1;
        rejected(candidate);
    }
    for (auto address : {"::", "::1", "::ffff:11.0.0.1", "64:ff9b::b00:1", "2002:b00:1::",
                         "2001:db8::1", "fc00::1", "fe80::1", "ff02::1", "3fff::1"})
        rejected(encode(lt::make_address(address), 1024));
    for (auto port : {1024u, 65535u}) {
        auto const candidate = encode(ip, port);
        verify(ito_lt_tracker_peer_allowed(candidate)
               && ito_lt_torrent_connect_peers(session, 8, &candidate, 1) == ITO_LT_STALE
               && ito_lt_torrent_connect_peers(session, 2, &candidate, 1) == ITO_LT_INVALID
               && ito_lt_torrent_connect_peers(session, 32, &candidate, 1) == ITO_LT_INVALID,
               "IPv6 candidate misclassified at ABI");
    }
}

inline void both_filters_and_roster_follow_listener_families()
{
    using namespace ito::native::torrent::tracker;
    auto const a = lt::make_address("11.0.0.2");
    auto const b = lt::make_address("2001:4860::2");
    auto const v4 = ito::native::network::encode(a, 1024);
    auto const v6 = ito::native::network::encode(b, 1024);
    ito_lt_endpoint const batch[] = {v4, v6};
    auto grant = dual_listener();
    Roster roster;
    verify(roster.append(8, batch, 2) == ITO_LT_INVALID && roster.empty(),
           "outbound-only transfer kept part of a mixed offer");
    roster.listen(grant);
    verify(roster.append(2, batch, 2) == ITO_LT_INVALID && !roster.origin({a, 1024}),
           "IPv4 UDP tracker invented an IPv6 candidate");
    verify(roster.append(8, batch, 2) == ITO_LT_OK
           && roster.origin({a, 1024}) == 8 && roster.origin({b, 1024}) == 8,
           "dual-stack did not admit both families");
    verify(roster.append(4, &v6, 1) == ITO_LT_OK
           && roster.origin({a, 1024}) == 8 && roster.origin({b, 1024}) == 4,
           "promotion changed the wrong source");
    roster.clear();
    verify(!roster.origin({b, 1024}) && roster.append(8, &v6, 1) == ITO_LT_INVALID,
           "withdrawal retained IPv6 authority");
    grant.address = 0;
    auto const only6 = incoming_filter(grant);
    roster.listen(grant);
    verify(valid(grant, 72) && only6.access(a) && !only6.access(b)
           && roster.append(16, &v4, 1) == ITO_LT_INVALID
           && roster.append(16, &v6, 1) == ITO_LT_OK && roster.origin({b, 1024}) == 16,
           "IPv6-only listener changed IPv4 authorization");
    grant.prefix = 24;
    verify(!valid(grant, 96), "IPv6-only listener acquired a local IPv4 subnet");
    roster.clear();
    grant = {0x0b000001, 1024, 2, 0, 1, {}};
    auto const only4 = incoming_filter(grant);
    roster.listen(grant);
    verify(valid(grant, 72) && !only4.access(a) && only4.access(b)
           && roster.append(8, &v6, 1) == ITO_LT_INVALID && roster.append(8, &v4, 1) == ITO_LT_OK,
           "IPv4-only listener widened a route");
}
}
