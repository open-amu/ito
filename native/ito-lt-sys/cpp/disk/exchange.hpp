// A single rendezvous owned by the disk, shared by its worker and host.
// The worker waits for a reply. A host thread may wait for a request newer
// than one it saw, and only learns its ticket: delivery still needs poll.
// Cancellation revokes even a delivered ticket and releases every waiter.
#pragma once

#include "ito_lt.h"
#include <libtorrent/span.hpp>
#include <chrono>
#include <condition_variable>
#include <functional>
#include <mutex>

namespace ito::native::disk {
// One part of a request's contiguous range, in the worker's own memory.
// A write only reads it.
struct Segment {
    char* bytes;
    uint32_t length;
};

class Exchange {
    enum class Phase { idle, ready, delivered, succeeded, failed, cancelled };

    std::mutex gate_;
    std::condition_variable replied_;
    std::condition_variable published_;
    Phase phase_ = Phase::idle;
    ito_lt_request request_{};
    // Borrowed from the worker inside submit. Bytes move only under
    // the gate while the request is ready or delivered, so neither a
    // cancellation nor the worker's return can race a copy.
    lt::span<Segment const> segments_;

    bool submit(uint32_t kind, uint64_t offset, uint32_t length,
                lt::span<Segment const> segments = {},
                std::function<void()> const* consume = nullptr);
public:
    bool read(uint64_t offset, lt::span<Segment const> targets, bool upload = false);
    bool read(uint64_t offset, uint32_t length, char* target, bool upload = false)
    {
        Segment const whole{target, length};
        return read(offset, {&whole, 1}, upload);
    }

    // Consume the previous buffer on the submitting worker. It must be
    // disjoint from the destination and may not re-enter the exchange.
    bool read_ahead(uint64_t offset, uint32_t length, char* target,
                    std::function<void()> const& consume)
    {
        Segment const whole{target, length};
        return submit(ITO_LT_READ, offset, length, {&whole, 1}, &consume);
    }

    bool write(uint64_t offset, lt::span<Segment const> sources);
    bool clear(uint64_t offset, uint32_t length) { return submit(ITO_LT_CLEAR, offset, length); }
    bool flush() { return submit(ITO_LT_FLUSH, 0, 0); }
    void cancel() noexcept;
    // Tickets only grow, so waiting for one after the last seen ticket
    // never misses a request published before the wait began.
    uint32_t wait(uint64_t after, std::chrono::microseconds timeout, uint64_t& ticket);
    uint32_t poll(ito_lt_request&, uint8_t* data);
    uint32_t complete(uint64_t ticket, uint32_t success, uint8_t const* data, uint32_t length, bool& upload);
};
}
