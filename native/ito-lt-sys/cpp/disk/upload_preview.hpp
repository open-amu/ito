// A connection can withdraw only its own outstanding hint. The entry is
// weak so the completion cannot retain an evicted piece. Upload serializes
// every decision on the hint with ordinary demand under its grant lock.
#pragma once

#include "layout.hpp"
#include "upload_cache.hpp"
#include <libtorrent/torrent_info.hpp>

namespace ito::native::disk {
struct UploadGrant {
    std::shared_ptr<lt::torrent_info const> metadata;
    std::vector<bool> selected;

    bool covers(lt::piece_index_t piece) const
    {
        auto const index = static_cast<unsigned>(static_cast<int>(piece));
        return index < selected.size() && selected[index];
    }
};

struct UploadPreview {
    using Permission = std::shared_ptr<UploadGrant const>;
    using Piece = UploadCache::Piece;
    Permission held;
    std::weak_ptr<Piece> entry;
    bool cancelled = false;

    static std::shared_ptr<UploadPreview> reserve(UploadCache& cache, Permission const& held,
        Layout const& layout, std::vector<lt::peer_request> const& queue)
    {
        auto previous = layout.end_piece();
        for (auto const& request : queue) {
            if (!layout.contains(request)) return {};
            if (request.piece == previous) continue;
            previous = request.piece;
            if (!held->covers(request.piece)) return {};
            if (cache.contains(request.piece)) continue;
            auto next = std::make_shared<UploadPreview>();
            next->held = held;
            next->entry = cache.reserve(request.piece, held->metadata->piece_length());
            return next;
        }
        return {};
    }

    bool blocks(lt::piece_index_t index) const
    {
        auto const filling = entry.lock();
        return filling && filling->index == index;
    }

    // The worker can receive a demand before the preview callback runs.
    // A new reservation must be distinct from a cancelled or empty slot.
    void before_demand(UploadCache& cache, lt::piece_index_t index) const
    {
        auto const prior = entry.lock();
        if (cache.current(prior) && prior->index == index
            && (cancelled || prior->verified.empty())) cache.invalidate(index);
    }

    void settle(UploadCache& cache, bool success) const
    {
        auto const piece = entry.lock();
        if (cache.current(piece) && (!success || cancelled)) cache.invalidate(piece->index);
    }
};
}
