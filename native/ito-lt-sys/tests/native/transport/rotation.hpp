// Capacity is a bound on retained endpoints, not on the number of discovery
// rounds. The backing libtorrent list must forget the exact retired pair.
#pragma once

#include "../torrent/fixture.hpp"
#include "endpoint.hpp"
#include "../../../cpp/torrent/tracker/pex.hpp"
#include "../../../cpp/torrent/tracker/roster.hpp"
#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/torrent.hpp>
#include <libtorrent/torrent_status.hpp>

namespace contract::torrent::rotation {
using namespace ito::native::torrent::tracker;

inline lt::tcp::endpoint endpoint(ito_lt_endpoint peer)
{
    return {ito::native::network::decode(peer), uint16_t(peer.port)};
}

inline void only_idle_entries_rotate_and_a_large_offer_retains_a_prefix()
{
    Roster roster;
    ito_lt_endpoint old[maximum]{}, fresh[maximum]{};
    for (uint32_t i = 0; i < maximum; ++i) {
        old[i] = wire_v4(0x0b000001, 1024 + i);
        fresh[i] = wire_v4(0x0c000001, 1024 + i);
    }
    verify(roster.append(8, old, maximum) == ITO_LT_OK, "initial discovery");
    std::set<lt::tcp::endpoint> all;
    for (auto peer : old) all.insert(endpoint(peer));
    verify(roster.append(1, fresh, maximum, all) == ITO_LT_ROSTER_FULL
           && roster.origin(endpoint(old[1])) == 8 && !roster.origin(endpoint(fresh[1])),
           "all-protected roster changed or falsely reported success");
    auto const live = std::set{endpoint(old[0]), endpoint(old[2])};
    ito_lt_endpoint const overlap[]{old[0], old[1], fresh[0], fresh[0]};
    verify(roster.append(4, overlap, 4, live) == ITO_LT_OK
           && roster.origin(endpoint(old[0])) == 4 && !roster.origin(endpoint(old[1]))
           && roster.origin(endpoint(old[3])) == 8 && roster.origin(endpoint(fresh[0])) == 4,
           "duplicate displaced a second peer or did not promote the live source");
    fresh[maximum - 1].port = 1;
    verify(roster.append(16, fresh, maximum, live) == ITO_LT_INVALID
           && roster.origin(endpoint(old[3])) == 8 && !roster.origin(endpoint(fresh[1])),
           "invalid tail displaced a previously admitted endpoint");
    fresh[maximum - 1].port = 1024 + maximum - 1;
    verify(roster.append(16, fresh, maximum, live) == ITO_LT_OK
           && roster.origin(endpoint(old[0])) == 4 && roster.origin(endpoint(old[2])) == 8
           && !roster.origin(endpoint(old[3])) && roster.origin(endpoint(fresh[1])) == 16
           && roster.origin(endpoint(fresh[maximum - 2])) == 16
           && !roster.origin(endpoint(fresh[maximum - 1])), "active slots not protected");
    verify(roster.append(2, old, maximum, live) == ITO_LT_OK
           && roster.origin(endpoint(old[0])) == 4 && roster.origin(endpoint(old[2])) == 2,
           "stronger source was downgraded");
}

inline void evicted_pair_leaves_the_retry_cache_even_when_both_filters_still_match(bool ipv6)
{
    // The paused torrent has a real retry list but cannot initiate traffic.
    auto settings = ito::native::network::closed_settings();
    settings.set_bool(lt::settings_pack::allow_multiple_connections_per_ip, true);
    lt::session backend(lt::session_params(settings, {}));
    lt::add_torrent_params params;
    auto const bytes = metadata();
    params.ti = std::make_shared<lt::torrent_info>(lt::span<char const>(bytes), lt::from_span);
    params.save_path = ".";
    params.flags = lt::torrent_flags::paused | lt::torrent_flags::apply_ip_filter;
    auto const handle = backend.add_torrent(params);
    Roster roster;
    Pex pex;
    // For IPv6 only the roster receives a simulated listener grant.
    // This fixture never gives libtorrent permission to bind an acceptor.
    if (ipv6) roster.listen(dual_listener());
    pex.configure(true, roster.listener());
    auto const ip = lt::make_address(ipv6 ? "2001:4860::a" : "11.0.0.1");
    ito_lt_endpoint batch[maximum]{};
    for (uint32_t i = 0; i < maximum; ++i) batch[i] = ito::native::network::encode(ip, 4000 + i);
    batch[2] = wire_v4(0x0c000001, 4000);
    auto const victim = endpoint(batch[0]);
    verify(roster.update(backend, handle, pex, 1, batch, maximum) == ITO_LT_OK, "initial roster");
    roster.connect(handle);
    verify(handle.status({}).list_peers == int(maximum) && pex.authorized(victim),
           "missing initial retries");
    auto const newcomer = wire_v4(0x0c000001, 5000);
    verify(roster.update(backend, handle, pex, 8, &newcomer, 1) == ITO_LT_OK,
           "admission at capacity");
    roster.connect(handle);
    verify(handle.status({}).list_peers == int(maximum)
           && !pex.authorized(victim) && pex.authorized(endpoint(newcomer)),
           "retired candidate retained a retry or PEX grant");
    std::packaged_task<bool()> forgotten([&] {
        auto const range = handle.native_handle()->find_peers(victim.address());
        return std::none_of(range.first, range.second, [&](auto const* peer) {
            return peer->port == victim.port();
        });
    });
    auto result = forgotten.get_future();
    lt::post(backend.get_context(), [task = std::move(forgotten)]() mutable { task(); });
    verify(result.get(), "stale exact pair remained dialable");
    verify(!backend.is_listening(), "unexpected listener");
    if (!ipv6) {
        ito_lt_route actual{};
        roster.inspect(backend, handle, actual);
        verify(actual.candidates == maximum, "roster drift");
    }
}
}
