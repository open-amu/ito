// libtorrent's file_storage can borrow names and hash pointers. Retain only
// the validated geometry. No torrent-owned string outlives new_torrent().
#pragma once

#include "ito_lt.h"
#include <libtorrent/file_storage.hpp>
#include <libtorrent/peer_request.hpp>
#include <algorithm>
#include <memory>
#include <vector>

namespace ito::native::disk {
class Layout {
    struct File {
        uint64_t end;
        bool padding;
    };
    std::vector<File> files_;
    int piece_length_;
    lt::piece_index_t end_piece_;

    explicit Layout(lt::file_storage const& layout)
        : piece_length_(layout.piece_length()), end_piece_(layout.end_piece()) {}

public:
    static std::unique_ptr<Layout const> capture(lt::file_storage const& layout)
    {
        if (!layout.is_valid() || layout.total_size() <= 0 || layout.num_files() > ITO_LT_MAX_FILES
            || layout.num_pieces() > ITO_LT_MAX_PIECES || layout.piece_length() < ITO_LT_BLOCK
            || layout.piece_length() > ITO_LT_MAX_PIECE || layout.piece_length() % ITO_LT_BLOCK != 0
            || layout.num_pieces() != 1 + (layout.total_size() - 1) / layout.piece_length())
            return {};
        std::unique_ptr<Layout> result(new Layout(layout));
        result->files_.reserve(layout.num_files());
        int64_t offset = 0;
        for (auto index : layout.file_range()) {
            auto const bytes = layout.file_size(index);
            if (layout.file_flags(index) & lt::file_storage::flag_symlink
                || layout.file_offset(index) != offset || bytes < 0 || bytes > layout.total_size() - offset)
                return {};
            offset += bytes;
            result->files_.push_back({static_cast<uint64_t>(offset), layout.pad_file_at(index)});
        }
        if (offset != layout.total_size()) return {};
        return result;
    }

    lt::piece_index_t end_piece() const { return end_piece_; }

    bool contains(lt::piece_index_t piece) const
    {
        return piece >= lt::piece_index_t{} && piece < end_piece_;
    }

    // An ordinary request covers one block or less inside a single piece.
    bool contains(lt::peer_request const& request) const
    {
        return contains(request.piece) && request.length > 0 && request.length <= ITO_LT_BLOCK
            && request.start >= 0 && request.start <= piece_size(request.piece) - request.length;
    }
    int num_files() const { return static_cast<int>(files_.size()); }
    bool padding(lt::file_index_t file) const { return files_[static_cast<int>(file)].padding; }

    // Validation bounds the product to 2^20 pieces of at most 2^22 bytes.
    uint64_t start(lt::piece_index_t piece) const
    {
        return static_cast<uint64_t>(static_cast<int>(piece)) * piece_length_;
    }

    int piece_size(lt::piece_index_t piece) const
    {
        return static_cast<int>(std::min<uint64_t>(piece_length_, files_.back().end - start(piece)));
    }

    // v2 aligns each file to a piece. The first extent containing the
    // start determines the hash width, excluding any subsequent padding.
    int piece_size2(lt::piece_index_t piece) const
    {
        auto const begin = start(piece);
        auto const file = std::upper_bound(files_.begin(), files_.end(), begin,
            [](uint64_t offset, File const& extent) { return offset < extent.end; });
        if (file == files_.end() || file->padding) return 0;
        return static_cast<int>(std::min<uint64_t>(piece_length_, file->end - begin));
    }
};
}
