// A priority notification has no request ID. Keep one mutation in flight
// and require an exact vector readback before authorizing any piece.
#pragma once

#include "ito_lt.h"
#include <libtorrent/torrent_info.hpp>
#include <libtorrent/torrent_handle.hpp>
#include <algorithm>
#include <vector>

namespace ito::native::torrent {
using Priorities = std::vector<lt::download_priority_t>;

// Grant whole pieces only. Unselected boundary bytes deny an entire
// piece. Synthetic padding neither confers nor disqualifies a grant.
inline std::vector<bool> shareable_pieces(lt::file_storage const& files, Priorities const& priorities)
{
    std::vector<bool> allowed(files.num_pieces(), false);
    for (bool const selected : {true, false}) {
        for (auto slot : files.file_range()) {
            if (!files.file_size(slot) || files.pad_file_at(slot)) continue;
            if ((priorities.at(static_cast<int>(slot)) == lt::default_priority) != selected) continue;
            auto const begin = files.file_offset(slot);
            auto const last = begin + files.file_size(slot) - 1;
            std::fill(allowed.begin() + begin / files.piece_length(),
                      allowed.begin() + last / files.piece_length() + 1, selected);
        }
    }
    return allowed;
}

class Selection {
    enum class Proof : uint32_t { absent, pending, notified, surveyed, withdrawn };
    Proof proof_ = Proof::absent;
    Priorities expected_;

public:
    bool pending() const { return proof_ == Proof::pending; }
    bool confirmed() const { return proof_ == Proof::notified || proof_ == Proof::surveyed; }
    Priorities const& expected() const { return expected_; }
    uint32_t evidence() const
    {
        return proof_ == Proof::withdrawn ? 0u : static_cast<uint32_t>(proof_);
    }
    void withdraw() { proof_ = Proof::withdrawn; }

    template<class Withdraw>
    uint32_t submit(lt::torrent_handle const& handle, lt::file_storage const& layout,
                    uint8_t const* enabled, uint32_t count, Withdraw withdraw_reads)
    {
        if (count != static_cast<uint32_t>(layout.num_files())) return ITO_LT_INVALID;
        Priorities requested(count, lt::dont_download);
        bool any = false;
        for (auto slot : layout.file_range()) {
            auto const index = static_cast<int>(slot);
            if (!enabled[index]) continue;
            if (enabled[index] != 1 || layout.pad_file_at(slot)) return ITO_LT_INVALID;
            requested[index] = lt::default_priority;
            any = true;
        }
        if (!any || (requested == expected_ && proof_ != Proof::withdrawn)) return ITO_LT_INVALID;
        // Close the old gate before an asynchronous operation can take effect.
        withdraw_reads();
        expected_ = std::move(requested);
        proof_ = Proof::pending;
        handle.prioritize_files(expected_);
        return ITO_LT_OK;
    }

    void invalidate()
    {
        if (confirmed()) proof_ = Proof::pending;
    }

    bool observe(Priorities const& actual, bool notified, bool survey)
    {
        if (proof_ == Proof::withdrawn) return !notified && expected_ == actual;
        if (proof_ == Proof::absent)
            return !notified && std::all_of(actual.begin(), actual.end(),
                [](auto p) { return p == lt::dont_download; });
        if (expected_ != actual) return pending() && !notified;
        if (survey) proof_ = Proof::surveyed;
        else if (notified && pending()) proof_ = Proof::notified;
        return true;
    }

    std::vector<bool> shareable(lt::file_storage const& files) const
    {
        return confirmed() ? shareable_pieces(files, expected_) : std::vector<bool>{};
    }

    // Waiting playback requests raise the piece priority. Require a
    // selected nonempty intersection before making any such change.
    bool covers(lt::file_storage const& files, lt::piece_index_t piece) const
    {
        return accepts(files, piece, nullptr, files.piece_size(piece));
    }

    // Host input covers the complete logical piece, including zero padding.
    // Boundary bytes of an unselected file never authorize an unrelated piece.
    bool accepts(lt::file_storage const& files, lt::piece_index_t piece,
                 uint8_t const* data, uint32_t length) const
    {
        if (!confirmed() || length != static_cast<uint32_t>(files.piece_size(piece))) return false;
        auto const begin = int64_t(static_cast<int>(piece)) * files.piece_length();
        auto const end = begin + length;
        bool selected = false;
        for (auto slot : files.file_range()) {
            auto const offset = files.file_offset(slot);
            if (offset >= end) break;
            auto const first = std::max(begin, offset);
            auto const last = std::min(end, offset + files.file_size(slot));
            if (first >= last) continue;
            if (files.pad_file_at(slot)) {
                if (data && !std::all_of(data + (first - begin), data + (last - begin),
                                 [](uint8_t byte) { return byte == 0; })) return false;
            } else if (expected_[static_cast<int>(slot)] == lt::default_priority) {
                selected = true;
            }
        }
        return selected;
    }
};
}
