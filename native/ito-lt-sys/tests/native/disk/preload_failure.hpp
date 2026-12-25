// Hold the exact upload ticket while a cancellation, a fence, or media
// damage competes with publishing the untrusted bytes.
#pragma once

#include "preload.hpp"

namespace contract::disk {
inline void a_cancelled_or_revoked_preview_cannot_seed_a_later_demand()
{
    for (bool revoke : {false, true}) {
        Fixture f;
        auto& gate = f.host.upload();
        verify(!f.host.statistics().jobs && gate.enable(grant()), "fresh grant");
        auto token = hint(f).lock();
        auto const ticket = f.take(ITO_LT_UPLOAD_READ, 2 * block, 9);
        verify(bool(token), "preview rejected");
        if (revoke) verify(gate.revoke() && !gate.enable(grant()), "grant not fenced");
        else gate.cancel_preview(token);
        auto const* reply = reinterpret_cast<uint8_t const*>("last-nine");
        verify(f.host.complete(ticket, 1, reply, 9) == ITO_LT_OK, "read failed");
        f.next();
        verify(f.host.idle() && gate.status().suspect < 0 && gate.enable(grant()),
               "withdrawn preview poisoned or leaked");
        f.disk->async_read(f.storage, {last, 0, 4}, [](auto buffer, auto error) {
            verify(buffer && !error && std::string(buffer.data(), buffer.size()) == "last",
                   "fresh demand lost bytes");
        }, lt::disk_interface::force_copy);
        f.supply(2 * block, "last-nine", ITO_LT_UPLOAD_READ);
        f.next();
        auto const stats = f.host.statistics();
        verify(f.host.idle() && stats.upload_bytes == 18 && stats.upload_misses == 1
               && !stats.upload_hits && !gate.status().rejected, "withdrawn bytes were reused");
    }
}

inline void a_foreground_write_or_clear_makes_the_preview_unusable()
{
    for (bool clear : {false, true}) {
        Fixture f;
        auto& gate = f.host.upload();
        verify(!f.host.statistics().jobs && gate.enable(grant()) && !hint(f).expired(), "fresh grant");
        auto const ticket = f.take(ITO_LT_UPLOAD_READ, 2 * block, 9);
        if (clear) {
            f.disk->async_clear_piece(f.storage, last, [](auto piece) {
                verify(piece == last, "clear moved");
            });
        } else {
            f.disk->async_write(f.storage, {last, 0, 9}, "last-nine", {},
                [](auto error) { verify(!error, "write failed"); });
        }
        auto const* reply = reinterpret_cast<uint8_t const*>(clear ? "last-nine" : "obsolete!");
        verify(f.host.complete(ticket, 1, reply, 9) == ITO_LT_OK, "preview reply rejected");
        f.acknowledge(clear ? ITO_LT_CLEAR : ITO_LT_WRITE, 2 * block, 9);
        f.next();
        f.next();
        verify(f.host.idle() && gate.status().enabled && gate.status().suspect < 0
               && f.host.clear_epoch() == (clear ? 1u : 0u) && !hint(f).expired(),
               "invalidated preview survived or caused false corruption");
        f.supply(2 * block, "last-nine", ITO_LT_UPLOAD_READ);
        f.next();
        verify(f.host.idle() && f.host.statistics().upload_bytes == 18, "refill lost");
    }
}

inline void failed_or_corrupt_preview_reads_revoke_without_delivering_data()
{
    for (bool corrupt : {false, true}) {
        Fixture f;
        auto& gate = f.host.upload();
        verify(!f.host.statistics().jobs && gate.enable(grant()) && !hint(f).expired(), "fresh grant");
        auto const ticket = f.take(ITO_LT_UPLOAD_READ, 2 * block, 9);
        auto const* bytes = reinterpret_cast<uint8_t const*>("last-bad!");
        verify(f.host.complete(ticket, corrupt, corrupt ? bytes : nullptr, corrupt ? 9 : 0)
               == ITO_LT_OK, "reply failed");
        f.next();
        auto const status = gate.status();
        auto const stats = f.host.statistics();
        verify(!status.enabled && status.suspect == 1 && !status.rejected
               && f.host.idle() && !f.host.failed() && !gate.enable(grant())
               && !stats.upload_hits && !stats.upload_misses && stats.upload_bytes == 9,
               "missing upload fault or fabricated peer activity");
    }
}

inline void abort_joins_the_worker_and_retires_one_unanswered_preview()
{
    Fixture f;
    auto& gate = f.host.upload();
    verify(gate.enable(grant()) && !hint(f).expired(), "fresh grant");
    auto const ticket = f.take(ITO_LT_UPLOAD_READ, 2 * block, 9);
    f.disk->abort(true);
    verify(!gate.status().enabled && !f.host.idle()
           && f.host.complete(ticket, 0, nullptr, 0) == ITO_LT_STALE, "close lost reservation");
    f.next();
    verify(f.host.idle() && !gate.status().pending && gate.status().suspect < 0
           && !f.network.poll_one(), "preview leaked or misdiagnosed an aborted read");
}
}
