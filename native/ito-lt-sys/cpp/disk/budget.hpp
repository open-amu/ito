// Only the network thread admits jobs and returns credits. Each class
// keeps its credit through callback delivery, even after leaving the worker.
#pragma once

#include "ito_lt.h"
#include <array>

namespace ito::native::disk {
enum class Work { read, write, hash, clear, flush, upload };

class JobBudget {
public:
    // 16 MiB of copied blocks. A one-block piece also needs one hash.
    static constexpr unsigned writes = 16 * 1024 * 1024 / ITO_LT_BLOCK;
    static constexpr unsigned hashes = writes;
    // Each partial final block can round up independently.
    static constexpr unsigned reads = ITO_LT_MAX_READ_BYTES / ITO_LT_BLOCK
        + ITO_LT_MAX_READ_REQUESTS - 1;
    // Completion, pause, recheck and teardown can all request a release
    // while the host is stalled. Give these payload-free fences a separate
    // queue allowance larger than the former shared 776-job ceiling. Flushes
    // inside a write or hash are covered by the parent job's credit.
    static constexpr unsigned flushes = 1024;

    bool can_receive() const
    {
        return available(Work::write) && available(Work::hash) && count(Work::clear) < writes;
    }

    bool take(Work kind, unsigned offline_blocks = 0)
    {
        // add_piece synchronously hands the disk an entire offline or
        // restart piece before the first callback can return. The picker
        // allows one such submission only while idle, with peers closed.
        if (!available(kind) && (kind != Work::write || count(kind) >= offline_blocks))
            return false;
        ++pending_[static_cast<unsigned>(kind)];
        return true;
    }

    void release(Work kind) { --pending_[static_cast<unsigned>(kind)]; }

private:
    std::array<unsigned, static_cast<unsigned>(Work::upload) + 1> pending_{};

    unsigned count(Work kind) const { return pending_[static_cast<unsigned>(kind)]; }

    bool available(Work kind) const
    {
        switch (kind) {
        case Work::read: return count(kind) < reads;
        case Work::write: return count(kind) < writes;
        case Work::hash: return count(kind) < hashes;
        // A v2 proof can invalidate multiple pieces. The picker locks each
        // one until its clear completes. Never borrow a pause fence for it.
        case Work::clear: return count(kind) < ITO_LT_MAX_PIECES;
        case Work::flush: return count(kind) < flushes;
        case Work::upload: return false; // Buffers own separate upload permits.
        }
        return false;
    }
};
}
