// Releases and stops may overlap while the host is servicing an earlier
// request. Each must cross the host boundary in submission order.
#pragma once

#include "fixture.hpp"
#include "../../../cpp/disk/budget.hpp"

namespace contract::disk {
inline void overlapping_releases_and_stops_wait_for_prior_writes_and_clears()
{
    Fixture f;
    unsigned calls = 0;
    f.disk->async_write(f.storage, {last, 0, 9}, "last-nine", {}, [&](auto const& error) {
        verify(!error && ++calls == 1, "write passed by a flush");
    });
    auto const held = f.take(ITO_LT_WRITE, 2 * block, 9);

    // Both release sites without handlers still owe a physical flush.
    f.disk->async_release_files(f.storage);
    f.disk->async_release_files(f.storage, [&] { verify(++calls == 2, "completion order"); });
    f.disk->async_stop_torrent(f.storage, [&] { verify(++calls == 3, "pause order"); });
    f.disk->async_clear_piece(f.storage, last, [&](auto piece) {
        verify(piece == last && ++calls == 4 && !f.host.clear_epoch(), "clear order");
    });
    f.disk->async_release_files(f.storage);
    f.disk->async_release_files(f.storage, [&] {
        verify(++calls == 5 && f.host.clear_epoch() == 1, "release passed a clear");
    });
    verify(!f.host.failed(), "fifth pending flush retired the session");
    f.disk->async_stop_torrent(f.storage, [&] {
        verify(++calls == 6 && !f.host.idle(), "stop passed a release");
    });
    verify(!f.host.failed() && !f.network.poll_one(), "stop cancelled an earlier fence");

    verify(f.host.complete(held, 1, nullptr, 0) == ITO_LT_OK, "prior write revoked");
    for (int i = 0; i < 3; ++i) f.acknowledge(ITO_LT_FLUSH);
    f.acknowledge(ITO_LT_CLEAR, 2 * block, 9);
    for (int i = 0; i < 3; ++i) f.acknowledge(ITO_LT_FLUSH);
    verify(!f.host.idle() && !calls, "flush credit returned before callback delivery");
    for (int i = 0; i < 8; ++i) f.next();
    verify(calls == 6 && f.host.idle() && !f.host.failed() && !f.network.poll_one(),
           "flush burst did not drain exactly once");
}

inline void a_full_release_queue_preserves_writes_and_returns_credit_after_callback_delivery()
{
    constexpr auto limit = ito::native::disk::JobBudget::flushes;
    Fixture f;
    unsigned released = 0;
    bool written = false;
    bool stopped = false;
    for (unsigned i = 0; i < limit; ++i)
        f.disk->async_release_files(f.storage, [&, i] {
            verify(i == released && !f.host.idle(), "release callback skipped or duplicated");
            ++released;
        });
    f.disk->async_write(f.storage, {last, 0, 9}, "last-nine", {}, [&](auto const& error) {
        verify(!error && released == limit, "full release queue rejected or reordered write");
        written = true;
    }, lt::disk_interface::flush_piece);
    verify(!f.host.failed(), "release consumed write capacity");
    f.acknowledge(ITO_LT_FLUSH);
    f.next();
    f.disk->async_stop_torrent(f.storage, [&] {
        verify(written && !stopped, "stop overtook embedded write flush");
        stopped = true;
    });
    verify(released == 1 && !f.host.failed(), "last delivered credit unavailable for stop");
    for (unsigned i = 1; i < limit; ++i) f.acknowledge(ITO_LT_FLUSH);
    f.acknowledge(ITO_LT_WRITE, 2 * block, 9);
    f.acknowledge(ITO_LT_FLUSH);
    f.acknowledge(ITO_LT_FLUSH);
    for (unsigned i = 0; i < limit + 1; ++i) f.next();
    verify(stopped && f.host.idle() && !f.host.failed() && !f.network.poll_one(),
           "stop did not drain after full release queue");
}

inline void an_unrepresentable_stop_retires_the_session_without_losing_callbacks()
{
    constexpr auto limit = ito::native::disk::JobBudget::flushes;
    Fixture f;
    unsigned released = 0;
    unsigned stopped = 0;
    for (unsigned i = 0; i < limit; ++i)
        f.disk->async_release_files(f.storage, [&] { ++released; });
    // Hold every completion on the network thread and one host reply.
    // A credit must cover the whole operation, including its callback.
    for (unsigned i = 1; i < limit; ++i) f.acknowledge(ITO_LT_FLUSH);
    auto const ticket = f.take(ITO_LT_FLUSH, 0, 0);
    verify(!released && !f.host.failed(), "release ceiling rejected early");
    f.disk->async_stop_torrent(f.storage, [&] { ++stopped; });
    verify(f.host.failed() && !f.host.idle(), "a dropped stop could appear successful");
    verify(f.host.complete(ticket, 1, nullptr, 0) == ITO_LT_STALE, "late release accepted");
    f.disk->abort(false);
    f.network.run();
    verify(released == limit && stopped == 1 && f.host.idle(), "shutdown lost a fence");
}
}
