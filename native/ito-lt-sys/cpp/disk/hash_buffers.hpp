// The disk worker owns up to two transfers. The host can fill only the
// range lent to its current ticket. Jobs cancels the exchange and joins
// the worker before either retained buffer is destroyed.
#pragma once

#include "exchange.hpp"
#include "leaf.hpp"
#include <libtorrent/hasher.hpp>
#include <algorithm>
#include <functional>
#include <memory>
#include <optional>

namespace ito::native::disk {
class HashBuffers {
    static constexpr int chunk = ITO_LT_MAX_TRANSFER;
    static constexpr int block = ITO_LT_BLOCK;
    static_assert(chunk % block == 0);

    class Buffer {
        std::unique_ptr<char[]> data_;
        int capacity_ = 0;
    public:
        char* reserve(int length)
        {
            // Only an exact, successful host reply initializes a range.
            // Never digest a failed read or unused capacity from an older job.
            if (capacity_ < length) {
                // Release before growing so replacement never needs a
                // third allocation, even transiently.
                data_.reset();
                capacity_ = 0;
                data_.reset(new char[length]);
                capacity_ = length;
            }
            return data_.get();
        }
    };
    Buffer first_;
    Buffer second_;

public:
    bool verify(Exchange& host, uint64_t base, int v1_size, int v2_size,
                lt::span<lt::sha256_hash> leaves, lt::sha1_hash& digest)
    {
        int const size = std::max(v1_size, v2_size);
        if (v1_size < 0 || v2_size < 0 || !size || size > ITO_LT_MAX_PIECE
            || base > UINT64_MAX - size || (!leaves.empty() && !v2_size)
            || leaves.size() < (v2_size + block - 1) / block) return false;
        std::optional<lt::hasher> v1;
        if (v1_size > 0) v1.emplace();

        char* current = first_.reserve(std::min(size, chunk));
        if (!host.read(base, std::min(size, chunk), current)) return false;
        int start = 0;
        bool valid = true;
        auto const consume = [&] {
            if (start < v1_size) v1->update(current, std::min(chunk, v1_size - start));
            int const end = std::min(start + chunk, v2_size);
            for (int offset = start; offset < end; offset += block) {
                int const n = std::min(block, end - offset);
                if (!v2_leaf(current + (offset - start), n, leaves[offset / block])) {
                    valid = false;
                    return;
                }
            }
        };
        if (size > chunk) {
            char* next = second_.reserve(std::min(size - chunk, chunk));
            // One ticket at a time. While the owner fills the other buffer,
            // hash only the previously acknowledged bytes on this worker.
            std::function<void()> const previous = std::cref(consume);
            for (int at = chunk; at < size; at += chunk) {
                // Even on digest failure, first settle the outstanding host borrow.
                if (!host.read_ahead(base + at, std::min(chunk, size - at), next, previous) || !valid)
                    return false;
                std::swap(current, next);
                start = at;
            }
        }
        consume();
        if (!valid) return false;
        if (v1) digest = v1->final();
        return true;
    }
};
}
