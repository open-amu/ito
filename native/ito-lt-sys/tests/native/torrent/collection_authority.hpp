// Only a successful full readback can renew playback authority. Exercise
// every operation family through the same C entry points as the driver.
#pragma once

#include "collection.hpp"
#include "ito_pex.h"

namespace contract::torrent {
inline void collection_rejects_bad_outputs_unloaded_and_retired_sessions()
{
    auto const session = open_session(64);
    uint32_t current = 79;
    alignas(uint32_t) uint8_t bytes[sizeof(uint32_t) + 1]{};
    verify(ito_lt_torrent_collect(session, nullptr) == ITO_LT_INVALID
           && ito_lt_torrent_collect(session, reinterpret_cast<uint32_t*>(bytes + 1)) == ITO_LT_INVALID
           && ito_lt_torrent_collect(session, &current) == ITO_LT_INVALID && current == 79
           && load(session, metadata()) == ITO_LT_OK
           && ito_lt_torrent_collect(session, &current) == ITO_LT_OK && !current
           && ito_lt_torrent_close(session) == ITO_LT_OK
           && ito_lt_torrent_collect(session, &current) == ITO_LT_STALE && !current,
           "invalid collection changed the output or authorized playback");
}

inline void even_rejected_mutations_invalidate_the_previous_readback()
{
    Collecting test;
    auto const s = test.session;
    auto const data = test.bytes.data();
    auto changed = [&](uint32_t actual, uint32_t expected, char const* failure) {
        verify(actual == expected && !test.collect() && test.wait().checked && test.collect(), failure);
    };
    uint32_t value = 0;
    changed(load(s, metadata()), ITO_LT_INVALID, "load");
    changed(ito_lt_torrent_load_magnet(s, data, 3), ITO_LT_INVALID, "magnet");
    changed(ito_lt_torrent_select(s, &test.enabled, 1), ITO_LT_INVALID, "select");
    changed(ito_lt_torrent_prefer_files(s, nullptr, 1), ITO_LT_INVALID, "invalid preference");
    changed(ito_lt_torrent_prefer_files(s, &test.enabled, 1), ITO_LT_OK, "preference");
    verify(ito_lt_torrent_inspect_preferences(s, &test.enabled, 1, &value) == ITO_LT_OK
           && value == 1 && test.collect(), "inspection changed playback authority");
    changed(ito_lt_torrent_pause(s, 0), ITO_LT_OK, "resume");
    changed(ito_lt_torrent_pause(s, 2), ITO_LT_INVALID, "invalid motion");
    changed(ito_lt_torrent_select(s, nullptr, 1), ITO_LT_INVALID, "invalid selection");
    changed(ito_lt_torrent_start(s), ITO_LT_INVALID, "start");
    changed(ito_lt_torrent_reset(s), ITO_LT_BUSY, "reset");
    changed(ito_lt_torrent_piece(s, 0, data, 3), ITO_LT_INVALID, "piece");
    changed(ito_lt_torrent_recheck(s, 0, data, 3), ITO_LT_INVALID, "recheck");
    changed(ito_lt_torrent_restart_ready(s, 0, &value), ITO_LT_INVALID, "restart preflight");
    changed(ito_lt_torrent_restart_piece(s, 0, data, 3), ITO_LT_INVALID, "restart piece");
    changed(ito_lt_torrent_set_upload(s, 1), ITO_LT_INVALID, "upload");
    changed(ito_lt_torrent_configure_transport(s, 0, 0, 0), ITO_LT_OK, "transport");
    changed(ito_lt_torrent_tracker_route(s, 1, 16, 16, 1), ITO_LT_INVALID, "tracker route");
    changed(ito_lt_torrent_proxy_route(s, 1, 16, 16, 1, 1080), ITO_LT_INVALID, "proxy route");
    ito_lt_listener listener{0xc0a80101, 6881, 0, 0, 1, {}};
    changed(ito_lt_torrent_listen_route(s, 1, 16, 16, 1, listener), ITO_LT_INVALID, "listener");
    ito_lt_endpoint peer{4, {192, 168, 1, 2}, 6881};
    changed(ito_lt_torrent_connect_peers(s, 32, &peer, 1), ITO_LT_INVALID, "peers");
    changed(ito_lt_torrent_discard_candidates(s, 8), ITO_LT_INVALID, "withdraw candidates");
    ito_pex_page page{};
    changed(ito_lt_torrent_poll_pex(s, &page), ITO_LT_INVALID, "PEX");
    // Exercise the post-readback capacity check with the single-file
    // fixture. The wire guard itself rejects an empty buffer earlier.
    changed(ito::native::torrent::torrents().call(s, [&](ito::native::torrent::Owner& owner) {
        ito_lt_snapshot snapshot{};
        return owner.inspect(snapshot, &test.slot, 0);
    }), ITO_LT_INVALID, "undersized layout");
    ito_lt_snapshot count{};
    changed(ito_lt_torrent_inspect(s, &count, nullptr, 0), ITO_LT_OK, "count kept authority");
    verify(count.file_count == 1 && !count.checked && !count.priorities, "count disclosed evidence");
    // The count query has no readback. The copy and paused queries do.
    uint8_t candidate = 0;
    verify(ito_lt_torrent_capture(s, nullptr, 0, &value) == ITO_LT_OK && value == 1 && !test.collect()
           && ito_lt_torrent_capture(s, &candidate, 1, &value) == ITO_LT_OK && candidate && test.collect()
           && ito_lt_torrent_reset(s) == ITO_LT_BUSY && !test.collect()
           && ito_lt_torrent_paused(s, &value) == ITO_LT_OK && !value && test.collect(),
           "full readback did not renew authority");
    test.close();
}

inline void neutral_queries_preserve_readback_and_only_a_fence_releases_statistics()
{
    Collecting test;
    auto const s = test.session;
    ito_lt_transport transport{};
    ito_lt_route route{};
    ito_lt_identity identity{};
    ito_lt_swarm swarm{};
    ito_lt_connected_peers peers{};
    verify(test.have() && ito_lt_torrent_inspect_transport(s, &transport) == ITO_LT_OK
           && ito_lt_torrent_connected_peers(s, &peers) == ITO_LT_INVALID
           && ito_lt_torrent_inspect_route(s, &route) == ITO_LT_INVALID
           && ito_lt_torrent_tracker_identity(s, &identity) == ITO_LT_INVALID
           && ito_lt_torrent_swarm(s, &swarm) == ITO_LT_INVALID && test.collect(),
           "neutral query invalidated the readback");
    // The first post includes an extra stats header. Treat it like any
    // unclassified alert, then exercise a batch of ordinary replies.
    verify(ito_lt_torrent_post_stats(s) == ITO_LT_OK && test.have() && !test.collect()
           && test.wait().checked && test.collect(), "unclassified alert was ignored");
    for (unsigned i = 0; i < ITO_LT_MAX_REQUESTS; ++i)
        verify(ito_lt_torrent_post_stats(s) == ITO_LT_OK, "early statistics limit");
    verify(test.have() && test.collect() && ito_lt_torrent_post_stats(s) == ITO_LT_BUSY
           && test.wait().checked && ito_lt_torrent_post_stats(s) == ITO_LT_OK,
           "statistics quota reset without a fence or remained held after one");
    test.close();
}
}
