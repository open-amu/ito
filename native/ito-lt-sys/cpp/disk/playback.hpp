// Only the torrent owner verifies playback replies and retires their slots.
// Keep these counts out of the worker lock and upload verification path.
#pragma once

#include "ito_lt.h"
#include <algorithm>
#include <chrono>

namespace ito::native::disk {
class PlaybackStats {
    using Clock = std::chrono::steady_clock;
    bool enabled_ = false;
    uint64_t v1_ = 0;
    uint64_t leaves_ = 0;
    uint64_t proofs_ = 0;
    uint64_t drains_ = 0;
    uint64_t delay_ = 0;
    uint64_t inspections_ = 0;
    uint64_t collections_ = 0;

    static void add(uint64_t& count, uint64_t delta = 1)
    {
        count += std::min(UINT64_MAX - count, delta);
    }

public:
    using Time = Clock::time_point;

    void v1() { add(v1_); }
    void leaf() { add(leaves_); }
    void proof() { add(proofs_); }
    void inspected() { if (enabled_) add(inspections_); }
    void collected() { if (enabled_) add(collections_); }
    PlaybackStats* active() { return enabled_ ? this : nullptr; }

    Time retire() const { return enabled_ ? Clock::now() : Time{}; }

    void drained(Time start)
    {
        if (start == Time{}) return;
        auto const delay = std::chrono::duration_cast<std::chrono::nanoseconds>(Clock::now() - start);
        add(drains_);
        add(delay_, static_cast<uint64_t>(delay.count()));
    }

    ito_lt_disk_stats snapshot(ito_lt_disk_stats stats)
    {
        enabled_ = true;
        stats.v1_hashes = v1_;
        stats.v2_leaf_hashes = leaves_;
        stats.v2_proof_hashes = proofs_;
        stats.playback_drains = drains_;
        stats.playback_drain_ns = delay_;
        stats.inspections = inspections_;
        stats.collections = collections_;
        return stats;
    }
};
}
