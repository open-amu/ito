// Verify independent job ceilings and cancellation before host mutation.
#pragma once

#include "fixture.hpp"
#include "../../../cpp/disk/budget.hpp"
#include <boost/asio/error.hpp>

namespace contract::disk {
inline void each_job_class_has_its_own_last_credit()
{
    using namespace ito::native::disk;
    JobBudget limits;
    auto fill = [&](Work kind, unsigned count) {
        for (unsigned i = 0; i < count; ++i) verify(limits.take(kind), "early admission cutoff");
        verify(!limits.take(kind), "job ceiling exceeded");
    };
    fill(Work::read, 519);
    fill(Work::flush, 1024);
    verify(limits.can_receive(), "housekeeping blocked a peer");
    for (auto kind : {Work::write, Work::hash}) {
        fill(kind, 1024);
        verify(!limits.can_receive(), "full transfer queue did not block a peer");
        limits.release(kind);
        verify(limits.can_receive(), "last transfer credit lost");
    }
    for (int i = 0; i < 1024; ++i) verify(limits.take(Work::clear), "clear blocked");
    verify(!limits.can_receive(), "clear backlog escaped admission");
    fill(Work::clear, ITO_LT_MAX_PIECES - 1024);
    verify(!limits.take(Work::upload), "upload bypassed its own permits");
}

inline void a_direct_excess_write_cancels_without_clearing_or_retiring_the_disk(
    void (*saturated)() = nullptr)
{
    Fixture f;
    unsigned returned = 0;
    auto success = [&](auto const& error) {
        verify(!error, "in-budget write failed");
        ++returned;
    };
    for (int i = 0; i < 1024; ++i)
        f.disk->async_write(f.storage, {last, 0, 9}, "last-nine", {}, success);
    auto const ticket = f.take(ITO_LT_WRITE, 2 * block, 9);
    bool cancelled = false;
    f.disk->async_write(f.storage, {last, 0, 9}, "discarded", {}, [&](auto const& error) {
        verify(error.ec == boost::asio::error::operation_aborted, "picker would clear the piece");
        cancelled = true;
    });
    f.next();
    verify(cancelled && !f.host.failed() && !returned, "overflow poisoned pending writes");
    // The first borrowed write still blocks the worker. No accepted job
    // can finish between the rejection and the supervisor's kill.
    if (saturated) saturated();
    verify(f.host.complete(ticket, 1, nullptr, 0) == ITO_LT_OK, "active ticket revoked");
    f.next();
    f.disk->async_write(f.storage, {last, 0, 9}, "last-nine", {}, success);
    for (int i = 0; i < 1024; ++i) {
        f.acknowledge(ITO_LT_WRITE, 2 * block, 9);
        f.next();
    }
    verify(returned == 1025 && f.host.idle() && !f.host.failed()
           && !f.host.clear_epoch() && !f.network.poll_one(), "write did not recover");
}
}
