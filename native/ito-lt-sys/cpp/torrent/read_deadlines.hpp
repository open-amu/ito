// Libtorrent's first time-critical deadline cancels unrelated blocks already
// on the wire. A queue snapshot cannot guard that deferred cancellation.
// Use the three picker levels above normal download priority for playback.
#pragma once

#include <libtorrent/torrent_handle.hpp>
#include <chrono>

namespace ito::native::torrent {
class ReadDeadlines {
    using Clock = std::chrono::steady_clock;
    using Time = Clock::time_point;
    Time first_ = Time::max();
    Time second_ = Time::max();

public:
    struct Waiting {
        Time due;
        lt::download_priority_t posted = lt::default_priority;

        explicit Waiting(int remaining) { update(remaining); }
        void update(int remaining) { due = Clock::now() + std::chrono::milliseconds(remaining); }

        void apply(lt::torrent_handle const& handle, lt::piece_index_t piece,
                   lt::download_priority_t priority)
        {
            if (posted == priority) return;
            handle.piece_priority(piece, priority);
            posted = priority;
        }
    };

    // Rebuild from the live slots after a seek, cancellation or promotion.
    // Equal deadlines share a level. Later requests still outrank background work.
    void consider(Waiting const& request)
    {
        if (request.due < first_) {
            second_ = first_;
            first_ = request.due;
        } else if (request.due != first_ && request.due < second_) {
            second_ = request.due;
        }
    }

    lt::download_priority_t priority(Waiting const& request) const
    {
        if (request.due == first_) return lt::top_priority;
        if (request.due == second_) return lt::download_priority_t{6};
        return lt::download_priority_t{5};
    }
};
}
