// A piece hash authenticates the ordered leaves. Re-reading any slice
// requires every overlapping leaf, even outside the requested bytes.
#pragma once

#include "ito_lt.h"
#include "leaf.hpp"
#include <algorithm>
#include <vector>

namespace ito::native::disk {
class BlockProof {
    static constexpr int block = ITO_LT_BLOCK;
    static constexpr int chunk = ITO_LT_MAX_TRANSFER;
    static_assert(chunk % block == 0);
    int size_ = 0;
    int payload_ = 0;
    bool failed_ = false;
    std::vector<lt::sha256_hash> leaves_;

    // v2's final block ends at the file boundary. Every following byte
    // must be zero, including full pad blocks in a hybrid.
    template <class Read, class Accept>
    bool walk(int begin, int end, Read read, Accept accept)
    {
        std::vector<char> scratch(std::min(end - begin, chunk));
        for (int at = begin; at < end; at += chunk) {
            int const length = std::min(chunk, end - at);
            if (!read(at, length, scratch.data())) return false;
            for (int i = 0; i < length; i += block) {
                int const count = std::min(block, length - i);
                int const used = std::clamp(payload_ - (at + i), 0, count);
                auto const* data = scratch.data() + i;
                if (!std::all_of(data + used, data + count, [](char c) { return c == 0; })) return false;
                lt::sha256_hash leaf;
                if (used && !v2_leaf(data, used, leaf)) {
                    failed_ = true;
                    return false;
                }
                if (!accept(at + i, data, count, used ? &leaf : nullptr)) return false;
            }
        }
        return true;
    }

public:
    int size() const { return static_cast<int>(leaves_.size()); }
    bool failed() const { return failed_; }

    // A parked reader owns its proof between synchronous calls. Copy
    // digest bytes only, without exporting C++ objects or retaining pins.
    void export_leaves(uint8_t* output) const
    {
        for (auto const& leaf : leaves_) output = std::copy(leaf.begin(), leaf.end(), output);
    }

    static BlockProof from_leaves(int size, int payload, uint8_t const* input, int count)
    {
        BlockProof proof;
        if (size < 1 || size > ITO_LT_MAX_PIECE || payload < 0 || payload > size || !input)
            return proof;
        proof.payload_ = payload ? payload : size;
        if (count != (proof.payload_ + block - 1) / block) return {};
        proof.size_ = size;
        proof.leaves_.reserve(count);
        for (int i = 0; i < count; ++i)
            proof.leaves_.emplace_back(reinterpret_cast<char const*>(input + 32 * i));
        return proof;
    }

    template <class Verify, class Read>
    bool scan(int size, int payload, lt::sha1_hash const* v1, Verify v2, Read read)
    {
        *this = {};
        if (size < 1 || size > ITO_LT_MAX_PIECE || payload < 0 || payload > size
            || (!payload && !v1)) return false;
        BlockProof candidate;
        candidate.size_ = size;
        candidate.payload_ = payload ? payload : size;
        candidate.leaves_.reserve((candidate.payload_ + block - 1) / block);
        lt::hasher hash;
        if (!candidate.walk(0, size, read,
            [&](int, char const* data, int count, lt::sha256_hash const* leaf) {
                if (v1) hash.update(lt::span<char const>{data, count});
                if (leaf) candidate.leaves_.push_back(*leaf);
                return true;
            })) {
            failed_ = candidate.failed();
            return false;
        }
        if (v1 && hash.final() != *v1) return false;
        if (payload && !v2(lt::span<lt::sha256_hash const>{candidate.leaves_})) return false;
        *this = std::move(candidate);
        return true;
    }

    template <class Read>
    bool copy(int start, int length, Read read, std::vector<char>& out)
    {
        if (start < 0 || length < 1 || length > ITO_LT_MAX_READ_BYTES || start > size_ - length)
            return false;
        int const end = start + length;
        std::vector<char> result(length);
        std::size_t filled = 0;
        if (!walk(start / block * block, std::min(size_, (end + block - 1) / block * block), read,
            [&](int at, char const* data, int count, lt::sha256_hash const* leaf) {
                if (leaf && *leaf != leaves_[at / block]) return false;
                int const skip = std::max(start - at, 0);
                if (skip >= count || at + skip != start + static_cast<int>(filled)
                    || filled >= result.size()) return false;
                auto const take = std::min(result.size() - filled, static_cast<std::size_t>(count - skip));
                std::copy_n(data + skip, take, result.data() + filled);
                filled += take;
                return true;
            }) || filled != result.size()) {
            bool const failure = failed_;
            *this = {};
            failed_ = failure;
            return false;
        }
        out = std::move(result);
        return true;
    }
};
}
