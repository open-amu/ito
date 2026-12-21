// A magnet can deliver its info dictionary before its v2 piece layers.
// A paused peer cannot fill a missing proof. Never enqueue an add_piece
// which could remain unverified until the same session resumes.
#pragma once

#include <libtorrent/torrent_handle.hpp>
#include <libtorrent/torrent_info.hpp>
#include <vector>

namespace ito::native::torrent {
class CheckpointHashes {
    // Positive evidence survives until the initial scan closes. At most
    // ITO_LT_MAX_PIECES bits. The upstream layer copy is transient.
    std::vector<bool> available_;
    bool paused_ = false;

    void sample(lt::torrent_handle const& handle, lt::file_storage const& files)
    {
        auto const layers = handle.piece_layers();
        available_.assign(files.num_pieces(), false);
        if (layers.size() != static_cast<size_t>(files.num_files())) return;
        for (auto slot : files.file_range()) {
            if (files.pad_file_at(slot) || files.file_size(slot) <= files.piece_length()) continue;
            auto const& hashes = layers[static_cast<int>(slot)];
            if (hashes.size() != static_cast<size_t>(files.file_num_pieces(slot))) continue;
            auto const first = static_cast<int>(files.piece_index_at_file(slot));
            for (size_t i = 0; i < hashes.size(); ++i)
                available_[first + i] = !hashes[i].is_all_zeros();
        }
    }

public:
    bool ready(lt::torrent_handle const& handle, lt::torrent_info const& metadata,
               lt::piece_index_t piece, bool paused)
    {
        if (!metadata.info_hashes().has_v2()) return true;
        auto const& files = metadata.files();
        auto const slot = files.file_index_at_piece(piece);
        // The authenticated file root covers a single piece directly.
        if (files.file_size(slot) <= files.piece_length()) return true;
        auto const index = static_cast<int>(piece);
        if (!paused_ && (paused || available_.empty() || !available_[index])) {
            sample(handle, files);
            paused_ = paused;
        }
        return available_[index];
    }
};
}
