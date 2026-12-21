// Piece deadlines only become visible after both selection checks succeed.
// Never deliver adjacent files or padding when a piece straddles a boundary.
#include "trial.hpp"
#include <libtorrent/torrent_status.hpp>
#include <algorithm>
#include <chrono>

namespace probe {
Pieces Trial::partial_pieces() const
{
    auto const& layout = source.files();
    auto const offset = layout.file_offset(selected);
    auto const first = int(offset / piece_bytes);
    auto const last = int((offset + layout.file_size(selected) - 1) / piece_bytes);
    require(first + 1 < last && last < source.num_pieces(), "missing interior piece");
    Pieces result(source.num_pieces(), false);
    result.set_bit(lt::piece_index_t(first + 1));
    if (disk) {
        result.set_bit(lt::piece_index_t(first));
        result.set_bit(lt::piece_index_t(last));
    }
    return result;
}

void Trial::transfer()
{
    auto const& layout = source.files();
    auto const begin = layout.file_offset(selected);
    auto const end = begin + layout.file_size(selected);
    int const first = int(begin / piece_bytes);
    int const last = int((end - 1) / piece_bytes);
    Pieces wanted(source.num_pieces(), false);
    if (mode == "restart" || managed_restart(mode)) {
        wanted = partial_pieces();
        if (mode == "managed_corrupt" || mode == "managed_boundary")
            wanted.clear_bit(lt::piece_index_t(first));
    }
    require(handle.status(lt::torrent_handle::query_pieces).pieces == wanted,
            "unexpected pieces before transfer");
    if (interrupted()) {
        wanted = partial_pieces();
        std::vector<lt::download_priority_t> subset(source.num_pieces(), lt::dont_download);
        for (auto piece : layout.piece_range())
            if (wanted[piece]) subset[int(piece)] = lt::default_priority;
        handle.prioritize_pieces(subset);
        require(handle.get_piece_priorities() == subset, "partial priority mismatch");
    }
    auto const start = std::chrono::steady_clock::now();
    handle.unset_flags(lt::torrent_flags::upload_mode);
    handle.connect_peer(peer);
    if (interrupted()) {
        wait("partial download incomplete", [&] { return handle.status().num_pieces == wanted.count(); });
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
