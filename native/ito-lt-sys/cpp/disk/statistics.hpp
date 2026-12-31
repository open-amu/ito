// A session opts into bounded diagnostics with its first snapshot. No
// offsets, identifiers, host paths or per-request samples are retained.
#pragma once

#include "ito_lt.h"
#include <algorithm>
#include <atomic>
#include <chrono>
#include <mutex>

namespace ito::native::disk {
class Statistics {
public:
    using Clock = std::chrono::steady_clock;
    using Time = Clock::time_point;

private:
    std::atomic<bool> enabled_{false};
    std::mutex gate_;
    ito_lt_disk_stats counts_{};
    Time blocked_{};

    static uint64_t elapsed(Time start)
    {
        auto const delta = Clock::now() - start;
        return static_cast<uint64_t>(std::chrono::duration_cast<std::chrono::nanoseconds>(delta).count());
    }

    // Keep cumulative diagnostics monotone even after a long saturation.
    static void add(uint64_t& value, uint64_t delta = 1)
    {
        value += std::min(UINT64_MAX - value, delta);
    }

    void throttle(Time now)
    {
        add(counts_.throttles);
        if (blocked_ == Time{}) blocked_ = now;
    }

public:
    ito_lt_disk_stats snapshot()
    {
        std::lock_guard lock(gate_);
        enabled_.store(true, std::memory_order_relaxed);
        auto copy = counts_;
        if (blocked_ != Time{}) add(copy.throttled_ns, elapsed(blocked_));
        return copy;
    }

    Time admit(bool throttle)
    {
        if (!enabled_.load(std::memory_order_relaxed)) return {};
        std::lock_guard lock(gate_);
        auto const now = Clock::now();
        ++counts_.queued;
        counts_.queue_peak = std::max(counts_.queued, counts_.queue_peak);
        if (throttle) this->throttle(now);
        return now;
    }

    void start(Time submitted)
    {
        if (submitted == Time{}) return;
        std::lock_guard lock(gate_);
        --counts_.queued;
        add(counts_.jobs);
        add(counts_.queue_ns, elapsed(submitted));
    }

    void throttle()
    {
        if (!enabled_.load(std::memory_order_relaxed)) return;
        std::lock_guard lock(gate_);
        throttle(Clock::now());
    }

    void drained()
    {
        if (!enabled_.load(std::memory_order_relaxed)) return;
        std::lock_guard lock(gate_);
        if (blocked_ == Time{}) return;
        add(counts_.throttled_ns, elapsed(blocked_));
        blocked_ = {};
    }

    void upload(bool hit)
    {
        if (!enabled_.load(std::memory_order_relaxed)) return;
        std::lock_guard lock(gate_);
        add(hit ? counts_.upload_hits : counts_.upload_misses);
    }

    void ticket(ito_lt_request const& request)
    {
        if (!enabled_.load(std::memory_order_relaxed)) return;
        std::lock_guard lock(gate_);
        switch (request.kind) {
        case ITO_LT_WRITE: add(counts_.write_bytes, request.length); break;
        case ITO_LT_READ:
            add(counts_.read_requests);
            add(counts_.read_bytes, request.length);
            break;
        case ITO_LT_UPLOAD_READ: add(counts_.upload_bytes, request.length); break;
        }
    }
};
}
