// Ito exposes a playback read only after re-hashing the whole piece: SHA-1
// for v1, and a SHA-256 leaf per 16 KiB block for v2. The reference applies
// the same hashing to every reply before timing it, so both paths are
// compared under one verification policy.
#pragma once

#include "sample.hpp"
#include <libtorrent/hasher.hpp>
#include <libtorrent/torrent_handle.hpp>
#include <libtorrent/torrent_info.hpp>
#include <algorithm>
#include <vector>

namespace playback {
class Verifier {
    static constexpr int leaf = 16384;
    lt::torrent_handle handle_;
    std::shared_ptr<lt::torrent_info const> metadata_;
    std::vector<lt::sha256_hash> layer_;

    // A completed download knows every piece root up front. A live stream
    // learns each root when its piece passes the picker's check, so refresh
    // at most once per piece, and only before the first use of that root.
    lt::sha256_hash const& root(lt::piece_index_t piece)
    {
        auto const index = static_cast<std::size_t>(static_cast<int>(piece));
        if (index >= layer_.size() || layer_[index].is_all_zeros()) {
            auto layers = handle_.piece_layers();
            require(layers.size() == 1 && static_cast<int>(layers[0].size()) == metadata_->num_pieces());
            layer_ = std::move(layers[0]);
        }
        require(index < layer_.size() && !layer_[index].is_all_zeros());
        return layer_[index];
    }

public:
    explicit Verifier(lt::torrent_handle const& handle)
        : handle_(handle), metadata_(handle.torrent_file())
    {
        require(metadata_ && (metadata_->info_hashes().has_v1() || metadata_->info_hashes().has_v2()));
        if (metadata_->info_hashes().has_v2()) {
            auto layers = handle_.piece_layers();
            require(layers.size() == 1);
            layer_ = std::move(layers[0]);
        }
    }

    bool matches(lt::piece_index_t piece, char const* bytes, int size)
    {
        auto const hashes = metadata_->info_hashes();
        if (hashes.has_v1() && lt::hasher(bytes, size).final() != metadata_->hash_for_piece(piece))
            return false;
        if (!hashes.has_v2()) return true;
        // Every sample piece is full, so the leaves form a perfect tree.
        require(size % leaf == 0 && ((size / leaf) & (size / leaf - 1)) == 0);
        std::vector<lt::sha256_hash> level;
        level.reserve(static_cast<std::size_t>(size / leaf));
        for (int offset = 0; offset < size; offset += leaf)
            level.push_back(lt::hasher256(bytes + offset, leaf).final());
        while (level.size() > 1) {
            for (std::size_t i = 0; i < level.size() / 2; ++i) {
                lt::hasher256 parent;
                parent.update(level[2 * i].data(), static_cast<int>(level[2 * i].size()));
                parent.update(level[2 * i + 1].data(), static_cast<int>(level[2 * i + 1].size()));
                level[i] = parent.final();
            }
            level.resize(level.size() / 2);
        }
        return level.front() == root(piece);
    }
};
}
