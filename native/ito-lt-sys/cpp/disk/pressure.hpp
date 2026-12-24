// Only libtorrent's network thread admits work and runs completions. A
// peer can supply several blocks in one receive, even after a throttle.
// Keep one weak subscription per peer until that entire burst has drained.
#pragma once

#include "ito_lt.h"
#include <libtorrent/disk_observer.hpp>
#include <algorithm>
#include <memory>
#include <vector>

namespace ito::native::disk {
class DownloadPressure {
    using Observer = std::weak_ptr<lt::disk_observer>;
    unsigned pending_ = 0;
    std::vector<Observer> waiting_;
public:
    // Let one merged host write fill up before throttling, the same 1 MiB
    // that libtorrent queues per peer by default. A lower mark caps every
    // merged write below the transfer size.
    static constexpr unsigned watermark = ITO_LT_MAX_TRANSFER / ITO_LT_BLOCK;

    // Count writes and hashes through callback delivery. Uploads, playback
    // reads and administrative barriers cannot hold a peer here.
    bool blocked() const { return pending_ >= watermark || !waiting_.empty(); }

    bool subscribe(Observer const& peer, unsigned limit)
    {
        waiting_.erase(std::remove_if(waiting_.begin(), waiting_.end(),
            [](Observer const& old) { return old.expired(); }), waiting_.end());
        for (auto const& old : waiting_)
            if (!old.owner_before(peer) && !peer.owner_before(old)) return true;
        if (waiting_.size() >= limit) return false;
        waiting_.push_back(peer);
        return true;
    }

    void accepted() { ++pending_; }

    void completed(bool closing)
    {
        if (--pending_ || waiting_.empty()) return;
        // Detach before calling out. on_disk can admit a new burst, whose
        // observers must belong to the next low-water notification.
        std::vector<Observer> ready;
        ready.swap(waiting_);
        if (closing) return;
        for (auto const& peer : ready)
            if (auto live = peer.lock()) live->on_disk();
    }
};
}
