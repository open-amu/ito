// All operations run under Upload's grant lock. Only the worker may own
// a whole piece outside that lock. A hint can retain only its weak identity.
#pragma once

#include "ito_lt.h"
#include "block_proof.hpp"
#include <libtorrent/peer_request.hpp>
#include <algorithm>
#include <array>
#include <memory>
#include <vector>

namespace ito::native::disk {
class UploadCache {
public:
    struct Piece {
        explicit Piece(lt::piece_index_t index) : index(index) {}
        lt::piece_index_t const index;
        std::vector<char> verified;
        // Hashed and re-read only by the serial worker. Other threads may
        // drop the reservation but never inspect the proof's contents.
        std::unique_ptr<BlockProof> proof;
        bool ready() const { return !verified.empty() || proof; }
    };

private:
    static constexpr int budget = 16 * 1024 * 1024;
    static constexpr int max_slots = 16;
    static_assert(budget / ITO_LT_CACHED_PIECE >= 4);
    static_assert((ITO_LT_MAX_PIECE / ITO_LT_BLOCK) * 32 <= ITO_LT_CACHED_PIECE);
    std::array<std::shared_ptr<Piece>, max_slots> recent_{};

    auto locate(lt::piece_index_t index)
    {
        return std::find_if(recent_.begin(), recent_.end(),
            [index](auto const& entry) { return entry && entry->index == index; });
    }

public:
    void clear() { recent_ = {}; }
    bool contains(lt::piece_index_t index) { return locate(index) != recent_.end(); }

    // Moving handles preserves the identity checked after each host read.
    Piece* touch(lt::piece_index_t index)
    {
        auto const at = locate(index);
        if (at == recent_.end()) return nullptr;
        if (at != recent_.begin()) std::rotate(recent_.begin(), at, at + 1);
        return recent_.front().get();
    }

    std::shared_ptr<Piece> reserve(lt::piece_index_t index, int width)
    {
        if (!touch(index)) {
            // Reserve a full slot even for the last short piece.
            int const slots = std::min(max_slots, budget / std::min<int>(width, ITO_LT_CACHED_PIECE));
            auto const last = recent_.begin() + slots - 1;
            *last = std::make_shared<Piece>(index);
            std::rotate(recent_.begin(), last, last + 1);
        }
        return recent_.front();
    }

    void invalidate(lt::piece_index_t index)
    {
        auto const at = locate(index);
        if (at == recent_.end()) return;
        at->reset();
        std::rotate(at, at + 1, recent_.end());
    }

    bool current(std::shared_ptr<Piece> const& piece) const
    {
        return piece && std::find(recent_.begin(), recent_.end(), piece) != recent_.end();
    }
};
}
