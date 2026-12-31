// Hold one real host ticket so the FIFO depth is deterministic. An
// observer must wake only after its own throttled write has completed.
#pragma once

#include "fixture.hpp"
#include "../../../cpp/disk/pressure.hpp"
#include <libtorrent/disk_observer.hpp>

namespace contract::disk {

inline void the_write_after_one_full_transfer_throttles_and_wakes_exactly_once()
{
    constexpr unsigned mark = ito::native::disk::DownloadPressure::watermark;
    struct Observer final : lt::disk_observer {
        unsigned wakes = 0;
        unsigned completed = 0;
        void on_disk() override
        {
            verify(completed == mark + 1 && !wakes, "early or duplicate disk wake");
            ++wakes;
        }
    };

    Fixture f;
    verify(f.host.statistics().jobs == 0, "diagnostics included earlier work");
    auto observer = std::make_shared<Observer>();
    bool held = false;
    f.disk->async_release_files(f.storage, [&] { held = true; });
    auto const ticket = f.take(ITO_LT_FLUSH, 0, 0);
    for (unsigned i = 0; i <= mark; ++i) {
        auto const throttled = f.disk->async_write(f.storage, {last, 0, 9}, "last-nine", observer,
            [&, i](auto const& error) {
                verify(!error && held && observer->completed == i, "write callback reordered");
                ++observer->completed;
            });
        verify(throttled == (i == mark), "incorrect backpressure threshold");
    }
    auto const blocked = f.host.statistics();
    verify(blocked.queued == mark + 1 && blocked.queue_peak == mark + 1 && blocked.jobs == 1
           && blocked.throttles == 1 && blocked.write_bytes == 0,
           "statistics changed or missed work before the flush");
    verify(!held && !observer->completed && !observer->wakes && !f.network.poll_one(),
           "observer ran while the host was blocked");
    verify(f.host.complete(ticket, 1, nullptr, 0) == ITO_LT_OK, "release failed");
    f.next();
    for (unsigned i = 0; i <= mark; ++i) {
        f.acknowledge(ITO_LT_WRITE, 2 * block, 9);
        f.next();
        verify(observer->completed == i + 1 && observer->wakes == unsigned(i == mark),
               "missing callback or incorrect wake count");
    }
    verify(!f.disk->async_write(f.storage, {last, 0, 9}, "last-nine", observer,
        [&](auto const& error) {
            verify(!error && observer->completed == mark + 1, "post-wake write failed");
            ++observer->completed;
        }), "idle queue remained throttled");
    f.acknowledge(ITO_LT_WRITE, 2 * block, 9);
    f.next();
    verify(observer->completed == mark + 2 && observer->wakes == 1 && f.host.idle()
           && !f.host.failed() && !f.network.poll_one(), "write pressure did not clear");
    auto const drained = f.host.statistics();
    verify(!drained.queued && drained.queue_peak == mark + 1 && drained.jobs == mark + 3
           && drained.throttles == 1 && drained.throttled_ns >= blocked.throttled_ns
           && f.host.statistics().throttled_ns == drained.throttled_ns
           && drained.write_bytes == 9 * (mark + 2) && !drained.read_bytes && !drained.upload_bytes,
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
    constexpr unsigned mark = ito::native::disk::DownloadPressure::watermark;
    constexpr unsigned writes = mark + 12;
    Fixture f;
    auto a = std::make_shared<Peer>();
    auto b = std::make_shared<Peer>();
    unsigned completed = 0;
    f.disk->async_release_files(f.storage, [] {});
    auto const ticket = f.take(ITO_LT_FLUSH, 0, 0);
    for (unsigned i = 0; i < writes; ++i) {
        bool const held = f.disk->async_write(f.storage, {last, 0, 9}, "last-nine",
            i % 2 ? a : b, [&](auto const& error) {
                verify(!error, "write failed under pressure");
                ++completed;
            });
        verify(held == (i >= mark), "incorrect throttle");
    }
    bool hashed = false;
    f.disk->async_hash(f.storage, last, {}, lt::disk_interface::v1_hash,
        [&](auto, auto const&, auto const& error) {
            verify(!error && completed == writes, "hash failed under pressure");
            hashed = true;
        });
    f.disk->async_read(f.storage, {last, 0, 1}, [&](auto, auto const& error) {
        verify(!error && hashed, "playback passed hash");
    });
    verify(f.host.complete(ticket, 1, nullptr, 0) == ITO_LT_OK, "release failed");
    f.next();
    for (unsigned i = 0; i < writes; ++i) {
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
    constexpr unsigned mark = DownloadPressure::watermark;
    auto peer = std::make_shared<Peer>();
    auto next = std::make_shared<Peer>();
    std::weak_ptr<Peer> held = peer;
    for (unsigned i = 0; i < mark; ++i) {
        verify(!pressure.blocked(), "premature throttle");
        pressure.accepted();
    }
    verify(pressure.blocked(), "missing throttle at watermark");
    verify(pressure.subscribe(peer, 1) && pressure.subscribe(peer, 1)
           && !pressure.subscribe(next, 1), "peer budget or deduplication");
    peer.reset();
    verify(held.expired() && pressure.subscribe(next, 1), "dead peer kept a slot");
    for (unsigned i = 0; i < mark; ++i) {
        verify(pressure.blocked(), "forgot waiter at partial drain");
        pressure.completed(true);
    }
    verify(!next->wakes && !pressure.blocked(), "retired peer rearmed");
}

inline void a_hundred_receivers_recheck_the_watermark_when_a_wake_refills_the_disk()
{
    using ito::native::disk::DownloadPressure;
    constexpr auto mark = DownloadPressure::watermark;
    constexpr unsigned limit = 100;
    struct Peer final : lt::disk_observer {
        DownloadPressure* disk = nullptr;
        std::weak_ptr<Peer> self;
        int bytes = 0;
        int notifications = 0;
        int resumed = 0;
        void on_disk() override { ++notifications; }
        static void wake(lt::disk_observer& observer, int remaining, bool choked)
        {
            auto& peer = static_cast<Peer&>(observer);
            verify(remaining == peer.bytes && choked, "late subscription replaced the suffix");
            auto& pressure = *peer.disk;
            if (pressure.blocked()) {
                verify(pressure.subscribe(peer.self, limit, remaining, choked, wake),
                       "second burst lost a waiting peer");
                return;
            }
            ++peer.resumed;
            if (remaining == 1)
                for (unsigned i = 0; i < mark; ++i) pressure.accepted();
        }
    };
    DownloadPressure pressure;
    std::array<std::shared_ptr<Peer>, limit> peers;
    auto const extra = std::make_shared<Peer>();
    verify(!pressure.subscribe(extra, limit, 0, false, Peer::wake) && !pressure.blocked(),
           "empty disk stranded a waiter");
    for (unsigned i = 0; i < mark; ++i) pressure.accepted();
    int bytes = 0;
    for (auto& peer : peers) {
        peer = std::make_shared<Peer>();
        peer->self = peer;
        peer->disk = &pressure;
        peer->bytes = ++bytes;
        verify(pressure.subscribe(peer, limit)
               && pressure.subscribe(peer, limit, peer->bytes, true, Peer::wake)
               && pressure.subscribe(peer, limit, 0, false, Peer::wake)
               && pressure.subscribe(peer, limit), "duplicate peer consumed a slot");
    }
    verify(!pressure.subscribe(extra, limit), "extra peer took a control slot");
    for (unsigned i = 0; i < mark; ++i) pressure.completed(false);
    verify(pressure.blocked() && peers.front()->resumed == 1, "first peer did not refill the queue");
    for (auto const& peer : peers) {
        verify(peer->notifications == 1, "lost or duplicated an existing write notification");
        verify(peer->resumed == int(peer == peers.front()), "reentrant burst passed the watermark");
    }
    for (unsigned i = 0; i < mark; ++i) pressure.completed(false);
    for (auto const& peer : peers)
        verify(peer->resumed == 1 && peer->notifications == 1, "missing or repeated resume");
    verify(!pressure.blocked(), "last wake left a stale subscription");
}
}
