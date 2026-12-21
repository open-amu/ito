// Exercise the exact metadata budget and 64-bit arithmetic without
// materializing the payload. Compare v2 boundaries to libtorrent itself.
#pragma once

#include "fixture.hpp"
#include "../../../cpp/disk/layout.hpp"

namespace contract::disk {
inline lt::file_storage sized(int piece_length, int piece_count)
{
    lt::file_storage layout;
    layout.add_file("large", int64_t{piece_length} * piece_count);
    layout.set_piece_length(piece_length);
    layout.set_num_pieces(piece_count);
    return layout;
}

inline void the_final_byte_of_the_maximum_layout_keeps_its_full_offset()
{
    Fixture f(sized(ITO_LT_MAX_PIECE, ITO_LT_MAX_PIECES));
    auto const piece = lt::piece_index_t{ITO_LT_MAX_PIECES - 1};
    f.disk->async_read(f.storage, {piece, ITO_LT_MAX_PIECE - 1, 1},
        [](auto buffer, auto const& error) {
            verify(!error && buffer && buffer.data()[0] == 'z', "4 TiB tail read");
        });
    f.supply(uint64_t{ITO_LT_MAX_PIECE} * ITO_LT_MAX_PIECES - 1, "z");
    f.next();
    for (auto layout : {sized(ITO_LT_MAX_PIECE + block, 1), sized(block, ITO_LT_MAX_PIECES + 1),
                        sized(block - 1, 1), sized(block + 1, 1)}) {
        Fixture denied(layout, false);
        verify(denied.host.failed() && !denied.host.checked(), "invalid piece geometry accepted");
    }
}

inline void the_layout_limit_counts_padding_and_empty_files()
{
    lt::file_storage source;
    source.add_file("tree/payload", block + 7);
    source.add_file("tree/pad", block - 7, lt::file_storage::flag_pad_file);
    for (int i = 2; i < ITO_LT_MAX_FILES; ++i)
        source.add_file("tree/empty-" + std::to_string(i), 0);
    source.set_piece_length(block);
    source.set_num_pieces(2);
    auto const layout = ito::native::disk::Layout::capture(source);
    verify(layout && layout->num_files() == ITO_LT_MAX_FILES, "file budget shortened");
    for (auto piece : source.piece_range()) {
        verify(layout->piece_size(piece) == source.piece_size(piece)
               && layout->piece_size2(piece) == source.piece_size2(piece), "geometry mismatch");
    }
    source.add_file("tree/one-too-many", 0);
    verify(!ito::native::disk::Layout::capture(source), "file budget exceeded");
}
}
