// A single rendezvous owned by the disk, shared by its worker and host.
// The worker alone waits. Cancellation revokes even a delivered ticket.
#pragma once

#include "ito_lt.h"
#include <array>
#include <condition_variable>
#include <mutex>

namespace ito::native::disk {
class Exchange {
    enum class Phase { idle, ready, delivered, succeeded, failed, cancelled };
    std::mutex gate_;
    std::condition_variable replied_;
    Phase phase_ = Phase::idle;
    ito_lt_request request_{};
    std::array<char, ITO_LT_BLOCK> bytes_;

    bool submit(uint32_t kind, uint64_t offset, uint32_t length,
                char const* source = nullptr, char* target = nullptr);
public:
    bool read(uint64_t offset, uint32_t length, char* target, bool upload = false)
    {
        return submit(upload ? ITO_LT_UPLOAD_READ : ITO_LT_READ, offset, length, nullptr, target);
    }

    bool write(uint64_t offset, uint32_t length, char const* source)
    {
        return submit(ITO_LT_WRITE, offset, length, source);
    }

    bool clear(uint64_t offset, uint32_t length) { return submit(ITO_LT_CLEAR, offset, length); }
    bool flush() { return submit(ITO_LT_FLUSH, 0, 0); }
    void cancel() noexcept;
    uint32_t poll(ito_lt_request&, uint8_t* data);
    uint32_t complete(uint64_t ticket, uint32_t success, uint8_t const* data, uint32_t length, bool& upload);
};
}
