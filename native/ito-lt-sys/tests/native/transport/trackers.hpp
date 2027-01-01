// An explicit reservation is still closed until a confirmed choice, a
// finite budget and an approved tracker protocol agree. No external traffic.
#pragma once

#include "../torrent/fixture.hpp"
#include "endpoint.hpp"
#include "topics.hpp"
#include "../../../cpp/torrent/tracker/roster.hpp"

namespace contract::torrent {
inline void ingress_limits()
{
    using namespace ito::native::torrent::tracker;
    auto g = dual_listener();
    auto const global = incoming_filter(g);
    for (auto ip : {"127.0.0.1","10.0.0.1","192.168.253.2","100.64.0.1","::1",
                    "2002:202::1","64:ff9b::1","3fff::1","2001:db8::1","fe80::1"})
        verify(global.access(lt::make_address(ip)) != 0, "non-global address admitted");
    for (auto ip : {"192.0.0.9","11.0.0.1","2001:1::3","2001:4860::1"})
        verify(global.access(lt::make_address(ip)) == 0, "global address excluded");
    verify(!valid(g, 96), "local discovery without subnet");
    g.prefix = 24;
    verify(valid(g, 96), "authorized subnet");
    auto const lan = incoming_filter(g);
    for (auto ip : {0xc0a8fd00u,0xc0a8fd01u,0xc0a8fdffu,0xc0a8fc01u})
        verify(!local_peer(g, wire_v4(ip, 1024)) && lan.access(lt::address_v4(ip)), "escaped subnet");
    verify(local_peer(g, wire_v4(0xc0a8fdfe, 1024)) && !lan.access(lt::address_v4(0xc0a8fdfe)),
           "last local host");
    g.prefix = 31;
    verify(!valid(g,96), "empty subnet");
    g.prefix = 15;
    verify(!valid(g,96), "subnet includes global addresses");
    g.prefix = 24;
    g.interface_index = 0;
    verify(!valid(g,96), "unspecified interface");
}

inline void roster_limits()
{
    ingress_limits();
    using namespace ito::native::torrent::tracker;
    Roster roster;
    ito_lt_endpoint entries[maximum]{};
    for (uint32_t i = 0; i < maximum; ++i) entries[i] = wire_v4(0x0b000001, 1024 + i);
    entries[batch_limit - 1].port = 1023;
    verify(roster.append(1, entries, batch_limit) == ITO_LT_INVALID && roster.empty(),
           "failed validation left a partial grant");
    entries[batch_limit - 1].port = UINT16_MAX;
    for (uint32_t pos = 0; pos < maximum; pos += batch_limit) {
        auto const count = std::min(batch_limit, maximum - pos);
        verify(roster.append(1, entries + pos, count) == ITO_LT_OK
               && roster.append(2, entries + pos, count) == ITO_LT_OK, "roster boundary or duplicate");
    }
    entries[0] = wire_v4(0x0c000001, 1024);
    verify(roster.append(2, entries, 1) == ITO_LT_OK, "full roster refused a new inactive replacement");
    roster.clear();
    verify(roster.empty() && roster.append(2, entries, 1) == ITO_LT_OK, "stale grant");
    for (auto port : {0u, 1u, 1023u, 65536u, UINT32_MAX})
        verify(!ito_lt_tracker_peer_allowed(wire_v4(0x08080808, port)), "invalid peer port");
    for (auto port : {1024u, 65535u})
        verify(ito_lt_tracker_peer_allowed(wire_v4(0x08080808, port)), "valid peer port");
}

inline void an_aggregate_roster_never_expands_a_source_page()
{
    using namespace ito::native::torrent::tracker;
    Roster roster;
    ito_lt_endpoint peers[200]{};
    for (uint32_t i = 0; i < 200; ++i) peers[i] = wire_v4(0x0b000001, 1024 + i);
    verify(roster.append(8, peers, 129) == ITO_LT_INVALID && roster.empty(), "oversized discovery page");
    verify(roster.append(8, peers, 128) == ITO_LT_OK
           && roster.append(16, peers + 128, 72) == ITO_LT_OK, "full two-page roster");
    for (uint32_t i = 0; i < 200; ++i)
        verify(roster.origin({lt::address_v4(0x0b000001), uint16_t(1024 + i)}) == (i < 128 ? 8u : 16u),
               "a second page displaced a still-authorized candidate");
}

inline void tracker_contract()
{
    topics::approved_topics_match_libtorrent_for_all_formats();
    auto site = metadata();
    site.insert(site.size() - 2, "7:privatei1e");
    uint64_t private_owner = 0;
    verify(ito_lt_torrent_open_trackers(128, &private_owner) == ITO_LT_OK
           && load(private_owner, site) == ITO_LT_OK, "site setup");
    for (uint32_t mask : {1u, 2u, 3u, 5u, 6u, 7u, 8u, UINT32_MAX})
        verify(ito_lt_torrent_tracker_route(private_owner, 4, 128, 256, mask) == ITO_LT_INVALID,
               "private worker admitted non-site origin");
    ito_lt_route site_route{};
    verify(ito_lt_torrent_tracker_route(private_owner, 4, 128, 256, 4) == ITO_LT_OK
           && ito_lt_torrent_inspect_route(private_owner, &site_route) == ITO_LT_OK
           && site_route.protocols == 4 && !site_route.https && !site_route.candidates
           && ito_lt_torrent_tracker_route(private_owner, 0, 0, 0, 0) == ITO_LT_OK
           && ito_lt_torrent_close(private_owner) == ITO_LT_OK, "private withdrawal");
    auto const plain = open_session(128);
    verify(load(plain, metadata()) == ITO_LT_OK
           && ito_lt_torrent_tracker_route(plain, 4, 128, 256, 1) == ITO_LT_INVALID
           && ito_lt_torrent_close(plain) == ITO_LT_OK, "plain route accepted trackers");
    uint64_t owner = 0;
    verify(ito_lt_torrent_open_trackers(128, &owner) == ITO_LT_OK
           && load(owner, metadata()) == ITO_LT_OK, "tracker setup");
    ito_lt_identity id{};
    ito_lt_route actual{};
    verify(ito_lt_torrent_tracker_route(owner, 0, 0, 0, 1) == ITO_LT_INVALID
           && ito_lt_torrent_tracker_route(owner, 4, 128, 256, 32) == ITO_LT_INVALID
           && ito_lt_torrent_tracker_route(owner, 4, 128, 256, 1) == ITO_LT_OK
           && ito_lt_torrent_tracker_identity(owner, &id) != ITO_LT_OK,
           "invalid grant or disclosure before selection");
    id = topics::select_and_identify(owner, 3);
    // Keep every attempted dial non-routable even if the check regresses.
    ito_lt_endpoint bad[]{wire_v4(0x0a000001, 6881), wire_v4(0x7f000001, 6881)};
    verify(ito_lt_torrent_discard_candidates(owner, 8) == ITO_LT_INVALID
           && ito_lt_torrent_discard_candidates(owner, 1) == ITO_LT_OK
           && ito_lt_torrent_discard_candidates(owner, 1) == ITO_LT_OK,
           "invalid or repeated withdrawal changed the grant");
    verify(ito_lt_torrent_connect_peers(owner, 1, bad, 2) == ITO_LT_INVALID
           && ito_lt_torrent_connect_peers(owner, 2, bad, 1) == ITO_LT_INVALID
           && ito_lt_torrent_connect_peers(owner, 1, bad, 129) == ITO_LT_INVALID
           && ito_lt_torrent_connect_peers(owner, 1, nullptr, 1) == ITO_LT_INVALID
           && ito_lt_torrent_inspect_route(owner, &actual) == ITO_LT_OK
           && actual.protocols == 1 && !actual.http && !actual.udp && !actual.candidates,
           "partial or unauthorized candidate registration");
    verify(ito_lt_torrent_tracker_route(owner, 0, 0, 0, 0) == ITO_LT_OK
           && ito_lt_torrent_tracker_identity(owner, &id) != ITO_LT_OK
           && ito_lt_torrent_inspect_route(owner, &actual) == ITO_LT_OK
           && !actual.protocols && !actual.candidates, "tracker withdrawal");
    verify(ito_lt_torrent_close(owner) == ITO_LT_OK
           && ito_lt_torrent_tracker_identity(owner, &id) == ITO_LT_STALE,
           "identity escaped registration");
    // Validate the complete wire-level origin table before resolving a
    // retired token. This reaches no socket or peer even for a valid bit.
    auto const valid = wire_v4(0x0b000001, 8181);
    ito_lt_endpoint page[129]{};
    for (auto& row : page) row = valid;
    for (auto source : {1u, 2u, 4u, 8u, 16u})
        verify(ito_lt_torrent_connect_peers(owner, source, page, 128) == ITO_LT_STALE
               && ito_lt_torrent_connect_peers(owner, source, page, 129) == ITO_LT_INVALID,
               "source page boundary changed");
    for (uint32_t origin : {1u, 2u, 4u, 8u, 16u})
        verify(ito_lt_torrent_discard_candidates(owner, origin) == ITO_LT_STALE
               && ito_lt_torrent_connect_peers(owner, origin, &valid, 1) == ITO_LT_STALE,
               "authorized origin dropped at ABI");
    auto const local = wire_v4(0xc0a8fd02u, 4000);
    verify(ito_lt_torrent_discard_candidates(owner, 32) == ITO_LT_STALE
           && ito_lt_torrent_connect_peers(owner, 32, &local, 1) == ITO_LT_STALE,
           "local multicast origin was not recognized");
    verify(ito_lt_torrent_connect_peers(owner, 1, &local, 1) == ITO_LT_INVALID,
           "public candidate escaped its address class");
    for (uint32_t origin : {0u, 3u, 9u, 17u, 32u, 64u, 128u, UINT32_MAX})
        verify(ito_lt_torrent_connect_peers(owner, origin, &valid, 1) == ITO_LT_INVALID,
               "invalid origin crossed ABI");
    for (uint32_t origin : {0u, 3u, 9u, 17u, 64u, 128u, UINT32_MAX})
        verify(ito_lt_torrent_discard_candidates(owner, origin) == ITO_LT_INVALID,
               "invalid withdrawal crossed ABI");
}
}
