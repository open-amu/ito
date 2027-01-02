// Exercise the exact metadata budget and 64-bit arithmetic without
// materializing the payload. Compare v2 boundaries to libtorrent itself.
#pragma once

#include "fixture.hpp"
#include "../../../cpp/disk/layout.hpp"

namespace contract::disk {
inline lt::file_storage sized(int piece_length, int piece_count)
{
    lt::file_storage layout;
    int64_t remaining = int64_t{piece_length} * piece_count;
    for (int n = 0; remaining; ++n) {
        auto const size = std::min(remaining, lt::file_storage::max_file_size);
        layout.add_file("large/" + std::to_string(n), size);
        remaining -= size;
    }
    layout.set_piece_length(piece_length);
    layout.set_num_pieces(piece_count);
    return layout;
}

inline void the_final_byte_of_the_maximum_layout_keeps_its_full_offset()
{
    // The file storage also bounds absolute offsets to 48 bits.
    constexpr int width = 64 << 20;
    Fixture f(sized(width, ITO_LT_MAX_PIECES));
    auto const piece = lt::piece_index_t{ITO_LT_MAX_PIECES - 1};
    f.disk->async_read(f.storage, {piece, width - 1, 1},
        [](auto buffer, auto const& error) {
            verify(!error && buffer && buffer.data()[0] == 'z', "maximum tail read");
        });
    f.supply(uint64_t{width} * ITO_LT_MAX_PIECES - 1, "z");
    f.next();
    for (int piece_bytes : {1, block - 1, block + 1, int(ITO_LT_MAX_PIECE)}) {
        Fixture allowed(sized(piece_bytes, 2));
        verify(!allowed.host.failed() && allowed.host.checked(), "odd v1 refused");
    }
    for (auto layout : {sized(ITO_LT_MAX_PIECE + block, 1), sized(block, ITO_LT_MAX_PIECES + 1)}) {
        Fixture denied(layout, false);
        verify(denied.host.failed() && !denied.host.checked(), "invalid piece geometry accepted");
    }
}

inline void the_layout_limit_counts_padding_and_empty_files()
{
    lt::file_storage source;
    source.add_file("tree/payload", block + 7);
    source.add_file("tree/pad", block - 7, lt::file_storage::flag_pad_file);
    for (int i = 2; i < 8192; ++i)
        source.add_file("tree/empty-" + std::to_string(i), 0);
    source.set_piece_length(block);
    source.set_num_pieces(2);
    auto const layout = ito::native::disk::Layout::capture(source);
    verify(layout && layout->num_files() == 8192, "file budget shortened");
    for (auto piece : source.piece_range()) {
        verify(layout->piece_size(piece) == source.piece_size(piece)
               && layout->piece_size2(piece) == source.piece_size2(piece), "geometry mismatch");
    }
    source.add_file("tree/one-too-many", 0);
    auto const larger = ito::native::disk::Layout::capture(source);
    verify(larger && larger->num_files() == 8193, "native slot count truncated");
}
}
