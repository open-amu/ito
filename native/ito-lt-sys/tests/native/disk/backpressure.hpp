// Hold one real host ticket so the FIFO depth is deterministic. An
// observer must wake only after its own throttled write has completed.
#pragma once

#include "fixture.hpp"
#include <libtorrent/disk_observer.hpp>

namespace contract::disk {

inline void the_ninth_queued_write_throttles_and_wakes_exactly_once()
{
    struct Observer final : lt::disk_observer {
        unsigned wakes = 0;
        unsigned completed = 0;
        void on_disk() override
        {
            verify(completed == 9 && !wakes, "early or duplicate disk wake");
            ++wakes;
        }
    };

    Fixture f;
    auto observer = std::make_shared<Observer>();
    bool held = false;
    f.disk->async_release_files(f.storage, [&] { held = true; });
    auto const ticket = f.take(ITO_LT_FLUSH, 0, 0);
    for (unsigned i = 0; i < 9; ++i) {
        auto const throttled = f.disk->async_write(f.storage, {last, 0, 9}, "last-nine", observer,
            [&, i](auto const& error) {
                verify(!error && held && observer->completed == i, "write callback reordered");
                ++observer->completed;
            });
        verify(throttled == (i == 8), "incorrect backpressure threshold");
    }
    verify(!held && !observer->completed && !observer->wakes && !f.network.poll_one(),
           "observer ran while the host was blocked");
    verify(f.host.complete(ticket, 1, nullptr, 0) == ITO_LT_OK, "release failed");
    f.next();
    for (unsigned i = 0; i < 9; ++i) {
        f.acknowledge(ITO_LT_WRITE, 2 * block, 9);
        f.next();
        verify(observer->completed == i + 1 && observer->wakes == unsigned(i == 8),
               "missing callback or incorrect wake count");
    }
    verify(!f.disk->async_write(f.storage, {last, 0, 9}, "last-nine", observer,
        [&](auto const& error) {
            verify(!error && observer->completed == 9, "post-wake write failed");
            ++observer->completed;
        }), "idle queue remained throttled");
    f.acknowledge(ITO_LT_WRITE, 2 * block, 9);
    f.next();
    verify(observer->completed == 10 && observer->wakes == 1 && f.host.idle()
           && !f.host.failed() && !f.network.poll_one(), "write pressure did not clear");
}
}
