// A matching alert can disprove the picker's earlier possession without
// invalidating its other pieces. Keep that fact across cancellation, loss
// and pause. Only the fenced reset withdraws the old picker.
#pragma once

#include "../disk/verification.hpp"
#include <libtorrent/alert_types.hpp>
#include <libtorrent/bitfield.hpp>
#include <libtorrent/torrent_info.hpp>
#include <vector>

namespace ito::native::torrent {
class ReadHealth {
    // Allocated on the first discrepancy, at most ITO_LT_MAX_PIECES bits.
    std::vector<bool> suspect_;

    static bool matches(lt::read_piece_alert const& reply, uint32_t capacity,
                        lt::torrent_info const& metadata, disk::ReadProof const& proof,
                        disk::PlaybackStats* stats)
    {
        if (reply.error || !reply.buffer || reply.size <= 0
            || reply.size != metadata.piece_size_for_req(reply.piece)
            || static_cast<uint32_t>(reply.size) > capacity) return false;
        return disk::verified(metadata, proof, reply.piece, reply.buffer.get(), reply.size, stats);
    }

public:
    // Only a failed verification creates the bitmap. The picker reset
    // discards it as a whole, so a snapshot need never scan its bits.
    bool needs_recheck() const { return !suspect_.empty(); }

    bool suspect(lt::piece_index_t piece) const
    {
        auto const index = static_cast<unsigned>(static_cast<int>(piece));
        return index < suspect_.size() && suspect_[index];
    }

    // The picker's bitfield can still include every suspect piece. Only
    // candidates that the old session could report as held may be replayed.
    void filter(lt::typed_bitfield<lt::piece_index_t>& pieces) const
    {
        if (!needs_recheck()) return;
        for (auto piece : pieces.range())
            if (suspect(piece)) pieces.clear_bit(piece);
    }

    // Only called after the owner has matched an outstanding slot for the
    // same torrent and piece. A mismatched identity is a protocol failure.
    bool verify(lt::read_piece_alert const& reply, uint32_t capacity,
                lt::torrent_info const& metadata, disk::ReadProof const& proof,
                disk::PlaybackStats* stats = nullptr)
    {
        if (matches(reply, capacity, metadata, proof, stats)) return true;
        invalidate(reply.piece, metadata.num_pieces());
        return false;
    }

    void invalidate(lt::piece_index_t piece, int pieces)
    {
        if (suspect_.empty()) suspect_.resize(pieces);
        suspect_.at(static_cast<unsigned>(static_cast<int>(piece))) = true;
    }
};
}
