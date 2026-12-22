// Hold one real host ticket so the FIFO depth is deterministic. An
// observer must wake only after its own throttled write has completed.
#pragma once

#include "fixture.hpp"
#include "../../../cpp/disk/pressure.hpp"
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
    verify(f.host.statistics().jobs == 0, "diagnostics included earlier work");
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
    auto const blocked = f.host.statistics();
    verify(blocked.queued == 9 && blocked.queue_peak == 9 && blocked.jobs == 1
           && blocked.throttles == 1 && blocked.write_bytes == 0,
           "statistics changed or missed work before the flush");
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
    auto const drained = f.host.statistics();
    verify(!drained.queued && drained.queue_peak == 9 && drained.jobs == 11
           && drained.throttles == 1 && drained.throttled_ns >= blocked.throttled_ns
           && f.host.statistics().throttled_ns == drained.throttled_ns
           && drained.write_bytes == 90 && !drained.read_bytes && !drained.upload_bytes,
           "bad totals or throttle interval remained open");
}

// One receive may deliver several more blocks after the first throttle.
// A wake for each of them can exhaust the job budget before the hash runs.
inline void a_burst_wakes_each_peer_once_after_the_last_hash_even_with_playback_queued()
{
    struct Peer final : lt::disk_observer {
        unsigned wakes = 0;
        void on_disk() override { ++wakes; }
    };
    Fixture f;
    auto a = std::make_shared<Peer>();
    auto b = std::make_shared<Peer>();
    unsigned completed = 0;
    f.disk->async_release_files(f.storage, [] {});
    auto const ticket = f.take(ITO_LT_FLUSH, 0, 0);
    for (unsigned i = 0; i < 20; ++i) {
        bool const held = f.disk->async_write(f.storage, {last, 0, 9}, "last-nine",
            i % 2 ? a : b, [&](auto const& error) {
                verify(!error, "write failed under pressure");
                ++completed;
            });
        verify(held == (i >= 8), "incorrect throttle");
    }
    bool hashed = false;
    f.disk->async_hash(f.storage, last, {}, lt::disk_interface::v1_hash,
        [&](auto, auto const&, auto const& error) {
            verify(!error && completed == 20, "hash failed under pressure");
            hashed = true;
        });
    f.disk->async_read(f.storage, {last, 0, 1}, [&](auto, auto const& error) {
        verify(!error && hashed, "playback passed hash");
    });
    verify(f.host.complete(ticket, 1, nullptr, 0) == ITO_LT_OK, "release failed");
    f.next();
    for (unsigned i = 0; i < 20; ++i) {
        f.acknowledge(ITO_LT_WRITE, 2 * block, 9);
        f.next();
        verify(!a->wakes && !b->wakes, "peer resumed before write and hash backlog drained");
    }
    f.supply(2 * block, "last-nine");
    f.next();
    verify(hashed && a->wakes == 1 && b->wakes == 1, "missing or duplicate peer wake");
    f.supply(2 * block, "l");
    f.next();
    verify(f.host.idle() && !f.host.failed() && a->wakes == 1 && b->wakes == 1,
           "playback changed download pressure");
}

inline void throttle_subscriptions_do_not_retain_peers_or_wake_a_retired_session()
{
    using ito::native::disk::DownloadPressure;
    struct Peer final : lt::disk_observer {
        unsigned wakes = 0;
        void on_disk() override { ++wakes; }
    };
    DownloadPressure pressure;
    auto peer = std::make_shared<Peer>();
    auto next = std::make_shared<Peer>();
    std::weak_ptr<Peer> held = peer;
    for (unsigned i = 0; i < 8; ++i) {
        verify(!pressure.blocked(), "premature throttle");
        pressure.accepted();
    }
    verify(pressure.blocked(), "missing throttle at watermark");
    verify(pressure.subscribe(peer, 1) && pressure.subscribe(peer, 1)
           && !pressure.subscribe(next, 1), "peer budget or deduplication");
    peer.reset();
    verify(held.expired() && pressure.subscribe(next, 1), "dead peer kept a slot");
    for (unsigned i = 0; i < 8; ++i) {
        verify(pressure.blocked(), "forgot waiter at partial drain");
        pressure.completed(true);
    }
    verify(!next->wakes && !pressure.blocked(), "retired peer rearmed");
}
}
