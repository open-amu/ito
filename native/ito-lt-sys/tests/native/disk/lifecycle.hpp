// Fences must follow accepted I/O, and cancelling an abandoned request must
// not strand the network thread behind its own outstanding callbacks.
#pragma once

#include <boost/asio/error.hpp>

#include "fixture.hpp"
#include <cerrno>

namespace contract::disk {
inline void read_buffer_ownership_outlives_the_worker()
{
    lt::disk_buffer_holder retained;
    {
        Fixture f;
        f.disk->async_read(f.storage, {first, 0, 3}, [&](auto buffer, auto const& error) {
            verify(!error && buffer, "read allocation failed");
            retained = std::move(buffer);
        });
        f.supply(0, "abc");
        f.next();
    }
    verify(retained && retained.size() == 3 && std::string(retained.data(), 3) == "abc",
           "worker retained read buffer ownership");
}

inline void pause_flushes_and_preserves_the_storage_for_later_clears()
{
    Fixture f;
    int calls = 0;
    f.disk->async_stop_torrent(f.storage, [&] { verify(++calls == 1, "pause fence ordering"); });
    f.disk->async_clear_piece(f.storage, last, [&](auto piece) {
        verify(++calls == 2 && piece == last && f.host.clear_epoch() == 0, "clear ordering");
    });
    f.disk->async_release_files(f.storage, [&] { verify(++calls == 3, "release ordering"); });
    f.acknowledge(ITO_LT_FLUSH);
    f.acknowledge(ITO_LT_CLEAR, block * 2, 9);
    f.acknowledge(ITO_LT_FLUSH);
    verify(f.host.clear_epoch() == 0 && !f.host.idle(), "clear visible before completion");
    f.next();
    f.next();
    f.next();
    verify(calls == 3 && f.host.clear_epoch() == 1 && f.host.checked()
           && !f.host.detached() && f.host.idle(), "pause detached or lost a fence");
    f.disk->async_read(f.storage, {last, 0, 9}, [](auto buffer, auto const& error) {
        verify(!error && buffer, "read after pause failed");
    });
    f.supply(2 * block, "last-nine");
    f.next();
    f.storage.reset();
    verify(!f.host.checked() && f.host.detached() && !f.host.failed(), "detach not observed");
}

inline void a_failed_clear_never_publishes_a_retry_credential()
{
    Fixture f;
    bool called = false;
    f.disk->async_clear_piece(f.storage, first, [&](auto) { called = true; });
    auto const ticket = f.take(ITO_LT_CLEAR, 0, block * 2);
    verify(f.host.complete(ticket, 0, nullptr, 0) == ITO_LT_OK, "clear error rejected");
    f.next();
    verify(called && f.host.failed() && f.host.idle() && f.host.clear_epoch() == 0,
           "failed clear was acknowledged");
}

inline void close_and_detach_revoke_unanswered_tickets_and_retire_every_callback()
{
    for (int path = 0; path < 4; ++path) {
        Fixture f;
        int calls = 0;
        f.disk->async_read(f.storage, {first, 0, block}, [&](auto buffer, auto const& error) {
            verify(error && !buffer && ++calls == 1, "read survived cancellation");
        });
        f.disk->async_write(f.storage, {last, 0, 9}, "last-nine", {}, [&](auto const& error) {
            verify(error.ec == boost::asio::error::operation_aborted && ++calls == 2,
                   "cancelled write would trigger a picker failure");
        });
        f.disk->async_stop_torrent(f.storage, [&] { verify(++calls == 3, "lost stop callback"); });
        auto const ticket = path ? f.take(ITO_LT_READ, 0, block) : 1;
        if (path == 1) f.host.cancel();
        if (path == 2) f.storage.reset();
        f.disk->abort(false);
        f.disk->abort(true);
        f.host.cancel();
        verify(f.host.complete(ticket, 1, f.data.data(), block) == ITO_LT_STALE,
               "ticket survived close");
        f.next();
        f.next();
        f.next();
        verify(calls == 3 && f.host.idle() && f.network.run() == 0, "cancel did not drain");
    }
}

inline void queue_budget_counts_callbacks_and_preserves_fences()
{
    Fixture f;
    constexpr unsigned budget = ITO_LT_MAX_READ_BYTES / block + ITO_LT_MAX_READ_REQUESTS - 1;
    unsigned returned = 0;
    for (unsigned i = 0; i < budget; ++i) {
        f.disk->async_read(f.storage, {first, 0, 1}, [&](auto, auto const& error) {
            verify(bool(error), "cancelled read succeeded");
            ++returned;
        });
    }
    verify(!f.host.failed(), "queue rejected maximum playback demand");
    auto const ticket = f.take(ITO_LT_READ, 0, 1);
    bool rejected = false;
    f.disk->async_read(f.storage, {first, 0, 1}, [&](auto, auto const& error) {
        verify(error.ec.value() == ENOBUFS, "over-budget job admitted");
        rejected = true;
    });
    for (unsigned i = 0; i <= budget; ++i) f.next();
    verify(f.host.failed() && rejected && returned == budget && f.host.idle(),
           "admission failure left an unanswered ticket");
    verify(f.host.complete(ticket, 1, f.data.data(), 1) == ITO_LT_STALE, "revoked reply accepted");
    Fixture fences;
    unsigned flushed = 0;
    for (unsigned i = 0; i < 4; ++i)
        fences.disk->async_stop_torrent(fences.storage, [&] { ++flushed; });
    verify(!fences.host.failed(), "reserved fence slots missing");
    fences.disk->async_stop_torrent(fences.storage, [&] { ++flushed; });
    verify(fences.host.failed(), "fence capacity silently exceeded");
    fences.disk->abort(false);
    fences.network.run();
    verify(flushed == 5 && fences.host.idle(), "lost a fence completion");
}

}
