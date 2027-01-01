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
#include <chrono>
#include <string>

namespace contract::torrent::rotation {
using namespace ito::native::torrent::tracker;

inline lt::tcp::endpoint endpoint(ito_lt_endpoint peer)
{
    return {ito::native::network::decode(peer), uint16_t(peer.port)};
}

inline void a_new_dht_generation_keeps_only_independent_retry_sources()
{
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
    pex.configure(roster.families());
    // The retired pair's address and port both remain in the filters.
    ito_lt_endpoint const old[]{wire_v4(0x0b000001, 4000), wire_v4(0x0b000001, 4001),
                                wire_v4(0x0c000001, 4000)};
    auto const fresh = wire_v4(0x0c000002, 4002);
    verify(roster.update(backend, handle, pex, 8, old, 3) == ITO_LT_OK
           && roster.update(backend, handle, pex, 16, old + 1, 1) == ITO_LT_OK
           && roster.update(backend, handle, pex, 4, old + 2, 1) == ITO_LT_OK,
           "mixed retry sources");
    roster.connect(handle);
    auto const ticket = pex.ticket(endpoint(old[1]));
    verify(handle.status({}).list_peers == 3 && ticket && roster.origin(endpoint(old[1])) == 8,
           "missing initial DHT retry");
    // Replace only the DHT. No transport change occurs on this writer.
    verify(roster.discard_candidates(backend, handle, pex, 8) == ITO_LT_OK
           && roster.discard_candidates(backend, handle, pex, 8) == ITO_LT_OK
           && handle.status({}).list_peers == 2, "DHT retries did not retire immediately");
    verify(roster.update(backend, handle, pex, 8, &fresh, 1) == ITO_LT_OK, "next DHT worker");
    roster.connect(handle);
    verify(handle.status({}).list_peers == 3 && !roster.origin(endpoint(old[0]))
           && !pex.authorized(endpoint(old[0])), "old DHT retry survived replacement");
    verify(roster.origin(endpoint(old[1])) == 16 && pex.ticket(endpoint(old[1])) == ticket
           && roster.origin(endpoint(old[2])) == 4 && roster.origin(endpoint(fresh)) == 8,
           "lost an independent retry source");
}

template <class Submit>
void fill(ito_lt_endpoint const (&entries)[maximum], Submit submit)
{
    for (uint32_t pos = 0; pos < maximum; pos += batch_limit)
        verify(submit(entries + pos, std::min(batch_limit, maximum - pos)) == ITO_LT_OK,
               "could not fill a multi-page roster");
}

inline void only_idle_entries_rotate_and_a_large_offer_retains_a_prefix()
{
    Roster roster;
    ito_lt_endpoint old[maximum]{}, fresh[maximum]{};
    for (uint32_t i = 0; i < maximum; ++i) {
        old[i] = wire_v4(0x0b000001, 1024 + i);
        fresh[i] = wire_v4(0x0c000001, 1024 + i);
    }
    fill(old, [&](auto entries, auto count) { return roster.append(8, entries, count); });
    std::set<lt::tcp::endpoint> all;
    for (auto peer : old) all.insert(endpoint(peer));
    verify(roster.append(1, fresh, batch_limit, all) == ITO_LT_ROSTER_FULL
           && roster.origin(endpoint(old[1])) == 8 && !roster.origin(endpoint(fresh[1])),
           "all-protected roster changed or falsely reported success");
    auto live = std::set{endpoint(old[0]), endpoint(old[2])};
    // Leave exactly one page minus two replaceable entries, even when the
    // roster spans several pages. Protect every connection on the last page.
    for (auto i = batch_limit; i < maximum; ++i) live.insert(endpoint(old[i]));
    ito_lt_endpoint const overlap[]{old[0], old[1], fresh[0], fresh[0]};
    verify(roster.append(4, overlap, 4, live) == ITO_LT_OK
           && roster.origin(endpoint(old[0])) == 4 && roster.origin(endpoint(old[1])) == 4
           && roster.origin(endpoint(old[2])) == 8 && !roster.origin(endpoint(old[3]))
           && roster.origin(endpoint(old[4])) == 8 && roster.origin(endpoint(fresh[0])) == 4,
           "rotation did not retire exactly the oldest unreported idle peer");
    fresh[batch_limit - 1].port = 1;
    verify(roster.append(16, fresh, batch_limit, live) == ITO_LT_INVALID
           && roster.origin(endpoint(old[1])) == 4 && !roster.origin(endpoint(fresh[1])),
           "invalid tail displaced a previously admitted endpoint");
    fresh[batch_limit - 1].port = 1024 + batch_limit - 1;
    verify(roster.append(16, fresh, batch_limit, live) == ITO_LT_OK
           && roster.origin(endpoint(old[0])) == 4 && roster.origin(endpoint(old[2])) == 8
           && !roster.origin(endpoint(fresh[0])) && roster.origin(endpoint(fresh[1])) == 16
           && roster.origin(endpoint(fresh[batch_limit - 2])) == 16
           && !roster.origin(endpoint(fresh[batch_limit - 1])), "active slots not protected");
    for (auto i = batch_limit; i < maximum; ++i)
        verify(roster.origin(endpoint(old[i])) == 8, "a later live source was displaced");
    verify(roster.append(2, old, batch_limit, live) == ITO_LT_OK
           && roster.origin(endpoint(old[0])) == 4 && roster.origin(endpoint(old[2])) == 2,
           "stronger source was downgraded");
}

inline void repeated_idle_peers_yield_in_admission_order_when_other_slots_run_out()
{
    Roster roster;
    ito_lt_endpoint old[maximum]{};
    std::set<lt::tcp::endpoint> live;
    for (uint32_t i = 0; i < maximum; ++i) {
        old[i] = wire_v4(0x0b000001, 1024 + i);
        if (i >= 4) live.insert(endpoint(old[i]));
    }
    fill(old, [&](auto entries, auto count) { return roster.append(8, entries, count); });

    // Only old[3] is both idle and absent. Two more slots must come from
    // repeated peers, regardless of their order in this response.
    ito_lt_endpoint const batch[]{old[2], old[0], old[1], old[4],
        wire_v4(0x0c000001, 1024), wire_v4(0x0c000001, 1025), wire_v4(0x0c000001, 1026)};
    verify(roster.append(4, batch, 7, live) == ITO_LT_OK
           && !roster.origin(endpoint(old[3])) && !roster.origin(endpoint(old[0]))
           && !roster.origin(endpoint(old[1])) && roster.origin(endpoint(old[2])) == 4
           && roster.origin(endpoint(old[4])) == 4, "repeated offers defeated idle rotation");
    for (auto i : {4, 5, 6})
        verify(roster.origin(endpoint(batch[i])) == 4, "repeated peer starved a newcomer");

    // Protection expires with the offer. A promoted source keeps its
    // original position even after previously live peers become idle.
    auto const next = wire_v4(0x0c000001, 1027);
    verify(roster.append(16, &next, 1) == ITO_LT_OK && !roster.origin(endpoint(old[2]))
           && roster.origin(endpoint(old[4])) == 4 && roster.origin(endpoint(next)) == 16,
           "repeat offer changed admission order");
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
    pex.configure(roster.families());
    auto const ip = lt::make_address(ipv6 ? "2001:4860::a" : "11.0.0.1");
    ito_lt_endpoint batch[maximum]{};
    for (uint32_t i = 0; i < maximum; ++i) batch[i] = ito::native::network::encode(ip, 4000 + i);
    batch[2] = wire_v4(0x0c000001, 4001);
    auto const retained = endpoint(batch[0]);
    auto const victim = endpoint(batch[1]);
    fill(batch, [&](auto entries, auto count) {
        return roster.update(backend, handle, pex, 1, entries, count);
    });
    roster.connect(handle);
    verify(handle.status({}).list_peers == int(maximum) && pex.authorized(victim),
           "missing initial retries");
    auto const ticket = pex.ticket(retained);
    auto const now = Pex::Clock::time_point{};
    std::string const frame = "d5:added0:e";
    verify(pex.receive(ticket, retained, frame, now), "missing initial PEX grant");
    ito_lt_endpoint const refresh[]{batch[0], wire_v4(0x0c000001, 5000)};
    verify(roster.update(backend, handle, pex, 8, refresh, 2) == ITO_LT_OK,
           "admission at capacity");
    roster.connect(handle);
    verify(handle.status({}).list_peers == int(maximum)
           && !pex.authorized(victim) && pex.authorized(endpoint(refresh[1])),
           "retired candidate retained a retry or PEX grant");
    verify(pex.ticket(retained) == ticket && roster.origin(retained) == 1
           && !pex.receive(ticket, retained, frame, now + std::chrono::milliseconds(59999))
           && pex.receive(ticket, retained, frame, now + std::chrono::minutes(1)),
           "refresh changed the stronger source, PEX ticket or cooldown");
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
