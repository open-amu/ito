// The network thread owns the subscriptions. Keep one weak entry per
// peer until all outstanding writes and hashes complete or are cancelled.
#pragma once

#include "ito_lt.h"
#include "ito_receive.hpp"
#include "statistics.hpp"
#include <algorithm>
#include <memory>
#include <vector>

namespace ito::native::disk {
class DownloadPressure {
    using Observer = std::weak_ptr<lt::disk_observer>;
    struct Waiter {
        Observer peer;
        int bytes;
        bool choked;
        Receive::Resume resume;
        bool notify;
    };
    unsigned pending_ = 0;
    std::vector<Waiter> waiting_;
public:
    // Let one merged host write fill up before throttling, the same 1 MiB
    // that libtorrent queues per peer by default. A lower mark caps every
    // merged write below the transfer size.
    static constexpr unsigned watermark = ITO_LT_MAX_TRANSFER / ITO_LT_BLOCK;

    // Count writes and hashes through callback delivery. Uploads, playback
    // reads and administrative barriers cannot hold a peer here.
    bool blocked() const { return pending_ >= watermark || !waiting_.empty(); }

    bool subscribe(Observer const& peer, unsigned limit, int bytes = 0, bool choked = false,
                   Receive::Resume resume = nullptr, Statistics* statistics = nullptr)
    {
        if (!pending_) return false;
        waiting_.erase(std::remove_if(waiting_.begin(), waiting_.end(),
            [](Waiter const& old) { return old.peer.expired(); }), waiting_.end());
        for (auto& old : waiting_) {
            if (old.peer.owner_before(peer) || peer.owner_before(old.peer)) continue;
            // A repeated setup_receive or disk write cannot replace an
            // unread suffix. The peer has only one outstanding read.
            if (!resume) old.notify = true;
            else if (!old.bytes) old = {peer, bytes, choked, resume, old.notify};
            return true;
        }
        if (waiting_.size() >= limit) return false;
        waiting_.push_back({peer, bytes, choked, resume, !resume});
        if (statistics) statistics->throttle();
        return true;
    }

    void accepted() { ++pending_; }

    void completed(bool closing, Statistics* statistics = nullptr)
    {
        if (--pending_ || waiting_.empty()) return;
        // Detach before calling out. on_disk can admit a new burst, whose
        // observers must belong to the next low-water notification.
        std::vector<Waiter> ready;
        ready.swap(waiting_);
        if (statistics) statistics->drained();
        if (closing) return;
        for (auto const& waiter : ready) {
            auto live = waiter.peer.lock();
            if (!live) continue;
            // Release any previous bw_disk flag before decoding. The
            // unread suffix still owns bw_network until it is consumed.
            if (waiter.notify) live->on_disk();
            if (waiter.resume) waiter.resume(*live, waiter.bytes, waiter.choked);
        }
    }
};
}
