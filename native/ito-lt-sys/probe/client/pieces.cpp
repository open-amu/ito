// Piece deadlines only become visible after both selection checks succeed.
// Never deliver adjacent files or padding when a piece straddles a boundary.
#include "trial.hpp"
#include <libtorrent/torrent_status.hpp>
#include <algorithm>
#include <chrono>

namespace probe {
void Trial::transfer()
{
    auto const& layout = source.files();
    auto const begin = layout.file_offset(selected);
    auto const end = begin + layout.file_size(selected);
    int const first = int(begin / piece_bytes);
    int const last = int((end - 1) / piece_bytes);
    bool const partial = mode == "crash";
    require(first + 1 < last && last < source.num_pieces(), "missing interior piece");
    auto const interior = lt::piece_index_t(first + 1);
    lt::typed_bitfield<lt::piece_index_t> wanted(source.num_pieces(), false);
    if (mode == "restart") wanted.set_bit(interior);
    require(handle.status(lt::torrent_handle::query_pieces).pieces == wanted,
            "unexpected pieces before transfer");
    if (partial) {
        // Pin progress to one full interior piece regardless of network speed.
        wanted.set_bit(interior);
        std::vector<lt::download_priority_t> one(source.num_pieces(), lt::dont_download);
        one[first + 1] = lt::default_priority;
        handle.prioritize_pieces(one);
        require(handle.get_piece_priorities() == one, "partial priority mismatch");
    }
    auto const start = std::chrono::steady_clock::now();
    handle.unset_flags(lt::torrent_flags::upload_mode);
    handle.connect_peer(peer);
    if (partial) {
        wait("partial download incomplete", [&] { return handle.have_piece(interior); });
        require(handle.status(lt::torrent_handle::query_pieces).pieces == wanted,
                "unexpected partial download");
        return;
    }
    auto const expected = expected_bytes(selected_payload);
    for (int i = first; i <= last; ++i) {
        auto const index = lt::piece_index_t(i);
        wanted.set_bit(index);
        handle.set_piece_deadline(index, 0, lt::torrent_handle::alert_when_available);
        wait("missing verified piece", [&] { return !alerts.piece.empty(); });
        require(alerts.received == index && handle.have_piece(index), "unverified piece");
        auto const absolute = std::int64_t(i) * piece_bytes;
        auto const offset = std::max(absolute, begin);
        auto const length = std::min(absolute + piece_bytes, end) - offset;
        require(offset == begin + read_bytes && length > 0
                && offset - absolute + length <= std::int64_t(alerts.piece.size()), "short piece");
        auto const data = alerts.piece.begin() + (offset - absolute);
        require(std::equal(data, data + length, expected.begin() + read_bytes), "wrong piece bytes");
        read_bytes += unsigned(length);
        alerts.piece.clear();
    }
    require(read_bytes == expected.size() && alerts.blocks, "incomplete selection");
    wait("selection not finished", [&] { return handle.status().is_finished; });
    require(handle.status(lt::torrent_handle::query_pieces).pieces == wanted,
            "downloaded pieces differ from selection");
    elapsed_us = std::chrono::duration_cast<std::chrono::microseconds>(
        std::chrono::steady_clock::now() - start).count();
    alerts.record("read_verified");
}
}
