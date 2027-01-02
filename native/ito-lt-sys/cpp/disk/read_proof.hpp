// A v2 magnet may lack a complete piece layer. Remember a digest of the
// exact leaf list passed to the picker. Only a successful picker read
// authorizes comparison. A stored digest alone proves no possession.
#pragma once

#include "leaf.hpp"
#include "playback.hpp"
#include <libtorrent/hasher.hpp>
#include <libtorrent/units.hpp>
#include <algorithm>
#include <array>
#include <memory>
#include <mutex>
#include <vector>

namespace ito::native::disk {
// Each leaf covers only the file bytes present in that block. The live
// picker and a session-free comparison aggregate those leaves differently.
template <class Consume>
bool read_leaves(char const* data, int size, PlaybackStats* stats, Consume consume)
{
    if (!data || size <= 0 || size > ITO_LT_MAX_PIECE) return false;
    for (int offset = 0; offset < size; offset += ITO_LT_BLOCK) {
        int const length = std::min<int>(ITO_LT_BLOCK, size - offset);
        if (stats) stats->leaf();
        lt::sha256_hash leaf;
        if (!v2_leaf(data + offset, length, leaf)) return false;
        consume(leaf);
    }
    return true;
}

class ReadProof {
    // At most 64 MiB of v2 metadata, allocated in 8 KiB pages as touched.
    // Reset is serialized with the disk fence and discards the old layout.
    using Page = std::array<lt::sha256_hash, 256>;
    mutable std::mutex gate_;
    std::vector<std::unique_ptr<Page>> pages_;

public:
    void reset()
    {
        std::lock_guard lock(gate_);
        pages_.clear();
    }

    void record(lt::piece_index_t piece, lt::span<lt::sha256_hash> leaves)
    {
        lt::hasher256 hash;
        for (auto const& leaf : leaves) hash.update(lt::span<char const>{leaf.data(), leaf.size()});
        auto const proof = hash.final();
        auto const index = static_cast<unsigned>(static_cast<int>(piece));
        std::lock_guard lock(gate_);
        if (pages_.size() <= index / 256) pages_.resize(index / 256 + 1);
        auto& page = pages_[index / 256];
        if (!page) page = std::make_unique<Page>();
        (*page)[index % 256] = proof;
    }

    bool matches(lt::piece_index_t piece, char const* data, int size, PlaybackStats* stats = nullptr) const
    {
        lt::hasher256 hash;
        if (!read_leaves(data, size, stats, [&](lt::sha256_hash const& leaf) {
            hash.update(lt::span<char const>{leaf.data(), leaf.size()});
        })) return false;
        if (stats) stats->proof();
        return matches(piece, hash);
    }

    bool matches(lt::piece_index_t piece, lt::span<lt::sha256_hash const> leaves) const
    {
        lt::hasher256 hash;
        for (auto const& leaf : leaves) hash.update(lt::span<char const>{leaf.data(), leaf.size()});
        return matches(piece, hash);
    }

private:
    bool matches(lt::piece_index_t piece, lt::hasher256& hash) const
    {
        auto const proof = hash.final();
        auto const index = static_cast<unsigned>(static_cast<int>(piece));
        std::lock_guard lock(gate_);
        return !proof.is_all_zeros() && index / 256 < pages_.size() && pages_[index / 256]
            && (*pages_[index / 256])[index % 256] == proof;
    }
};
}
