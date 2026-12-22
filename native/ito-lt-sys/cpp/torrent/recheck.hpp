// A reset withdraws all old proof. Only members of the old picker may
// be resubmitted, each once, while the replacement remains paused.
#pragma once

#include "ingest.hpp"
#include "peer_transport.hpp"

namespace ito::native::torrent {

class Recheck {
    lt::typed_bitfield<lt::piece_index_t> previous_;
    bool clearing_ = false;
public:
    uint32_t reset(lt::torrent_handle const& handle, ManagedDisk& disk, PeerTransport& network,
                   Selection& selection, Ingest& ingest, int pieces, ReadHealth const& health)
    {
        auto status = handle.status(lt::torrent_handle::query_pieces);
        if (status.pieces.size() != pieces || !(status.flags & lt::torrent_flags::paused))
            return ITO_LT_FAILED;
        if (!disk.reset()) return ITO_LT_BUSY;
        previous_ = std::move(status.pieces);
        health.filter(previous_);
        clearing_ = true;
        network.reset(handle);
        selection.withdraw();
        ingest = Ingest{};
        handle.force_recheck();
        return ITO_LT_OK;
    }

    bool clearing() const { return clearing_; }

    bool verify_empty(lt::torrent_handle const& handle)
    {
        if (!clearing_) return false;
        auto const status = handle.status(lt::torrent_handle::query_pieces);
        if (status.pieces.size() != previous_.size() || status.pieces.count() != 0) return false;
        clearing_ = false;
        return true;
    }

    bool accepts(lt::piece_index_t piece) const
    {
        return !clearing_ && piece < previous_.end_index() && previous_[piece];
    }

    void consume(lt::piece_index_t piece) { previous_.clear_bit(piece); }
    void finish() { previous_ = {}; }
};
}
