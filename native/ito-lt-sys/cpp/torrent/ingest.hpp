// Only one complete piece may be under verification. A missing alert
// cannot look like rejection until the backend has completed its clear.
#pragma once

#include "selection.hpp"
#include "read_health.hpp"
#include "../disk/disk.hpp"
#include <variant>

namespace ito::native::torrent {

class Ingest {
    struct Ready {};
    struct Submitted {
        lt::piece_index_t piece;
        uint64_t before_clear;
    };
    struct Rejected {};
    std::variant<Ready, Submitted, Rejected> phase_;

public:
    void reject() { phase_ = Rejected{}; }
    bool pending() const { return std::holds_alternative<Submitted>(phase_); }
    uint32_t status() const
    {
        if (pending()) return 1;
        return std::holds_alternative<Rejected>(phase_) ? 2u : 0u;
    }

    uint32_t submit(lt::torrent_handle const& handle, lt::torrent_info const& metadata,
                    Selection const& selection, ManagedDisk const& disk,
                    lt::piece_index_t piece, uint8_t const* data, uint32_t length,
                    ReadHealth const& health)
    {
        if (!selection.accepts(metadata.files(), piece, data, length)) return ITO_LT_INVALID;
        if (health.suspect(piece)) return ITO_LT_PIECE_RECHECK_REQUIRED;
        if (handle.have_piece(piece)) return ITO_LT_INVALID;
        // v2-only omits the trailing pad in a request. Hybrids cover it in
        // the v1 hash, so use libtorrent's precise length after checking it.
        auto const request_size = metadata.piece_size_for_req(piece);
        if (request_size <= 0 || static_cast<uint32_t>(request_size) > length)
            return ITO_LT_INVALID;
        std::vector<char> owned(data, data + request_size);
        phase_ = Submitted{piece, disk.clear_epoch()};
        handle.add_piece(piece, std::move(owned));
        return ITO_LT_OK;
    }

    void observe(lt::torrent_handle const& handle, ManagedDisk const& disk)
    {
        auto const* submitted = std::get_if<Submitted>(&phase_);
        if (!submitted || !disk.idle()) return;
        if (handle.have_piece(submitted->piece)) phase_ = Ready{};
        else if (submitted->before_clear != disk.clear_epoch()) phase_ = Rejected{};
    }
};
}
