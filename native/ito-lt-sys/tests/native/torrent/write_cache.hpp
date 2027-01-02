// Offer two of three pieces. Finishing the torrent would legitimately
// release its files and obscure the flush caused by an individual hash.
#pragma once

#include "loopback.hpp"
#include "upload.hpp"
#include <libtorrent/hasher.hpp>

namespace contract::torrent {
inline void downloaded_pieces_do_not_flush_the_group_before_pause()
{
    using namespace std::chrono;
    lt::session peer(upload::settings(true));
    // The disabled disk serves zeroes. Only the external peer uses it.
    std::string const block(ITO_LT_BLOCK, '\0');
    auto const digest = lt::hasher(block.data(), ITO_LT_BLOCK).final().to_string();
    auto const raw = "d4:infod6:lengthi49152e4:name1:x12:piece lengthi16384e6:pieces60:"
        + digest + digest + digest + "ee";
    auto params = ito::native::torrent::admission(ito::native::torrent::parse(
        reinterpret_cast<uint8_t const*>(raw.data()), contract::abi_length(raw.size())));
    verify(bool(params.ti), "invalid three-piece torrent");
    params.extensions.clear();
    params.extensions.push_back(lt::create_ut_metadata_plugin);
    params.file_priorities.front() = lt::default_priority;
    params.flags &= ~lt::torrent_flags::default_dont_download;
    params.have_pieces.resize(3, false);
    for (int i : {0, 1}) params.have_pieces.set_bit(lt::piece_index_t{i});
    auto const publisher = peer.add_torrent(params);
    auto const deadline = steady_clock::now() + seconds(10);
    while (!peer.listen_port() || !publisher.have_piece(lt::piece_index_t{1})) {
        verify(steady_clock::now() < deadline, "partial seed not ready");
        std::this_thread::yield();
    }
    lt::add_torrent_params identity;
    identity.info_hashes = publisher.info_hashes();
    uint64_t session = 0;
    verify(ito_lt_torrent_open_loopback(64, peer.listen_port(), &session) == ITO_LT_OK
           && admit(session, lt::make_magnet_uri(identity)) == ITO_LT_OK, "partial seed rejected");

    auto scratch = transfer();
    std::array<Block, 2> disk{};
    std::array<bool, 2> written{};
    std::array<bool, 2> read_back{};
    unsigned flushes = 0;
    auto wait = [&](auto done) {
        for (;;) {
            verify(steady_clock::now() < deadline, "partial download stalled");
            ito_lt_request job{};
            verify(ito_lt_torrent_poll(session, &job, scratch.data(), contract::abi_length(scratch.size()))
                   == ITO_LT_OK, "download disk poll failed");
            if (job.ticket) {
                uint8_t const* data = nullptr;
                if (job.kind == ITO_LT_FLUSH) ++flushes;
                else {
                    auto const index = job.offset / ITO_LT_BLOCK;
                    verify(index < disk.size() && job.offset % ITO_LT_BLOCK == 0
                           && job.length == ITO_LT_BLOCK, "unexpected download extent");
                    auto& piece = disk[index];
                    if (job.kind == ITO_LT_WRITE) {
                        verify(!written[index], "duplicate piece write");
                        std::copy_n(scratch.begin(), piece.size(), piece.begin());
                        written[index] = true;
                    } else {
                        verify(job.kind == ITO_LT_READ && written[index] && !read_back[index],
                               "expected a single hash read after each write");
                        data = piece.data();
                        read_back[index] = true;
                    }
                }
                verify(ito_lt_torrent_complete(session, job.ticket, 1, data, data ? job.length : 0)
                       == ITO_LT_OK, "download disk completion failed");
            }
            ito_lt_snapshot view{};
            ito_lt_file file{};
            auto const result = ito_lt_torrent_inspect(session, &view, &file, 1);
            verify(result == ITO_LT_OK || result == ITO_LT_BUSY, "partial download lost its picker");
            if (result == ITO_LT_OK && view.checked && view.idle && done(view)) return;
            std::this_thread::yield();
        }
    };
    wait([](auto const& view) { return !view.payload_bytes; });
    uint8_t const enabled = 1;
    verify(ito_lt_torrent_select(session, &enabled, 1) == ITO_LT_OK, "selection refused");
    wait([](auto const& view) { return view.priorities == 2; });
    ito_lt_connected_peers page{};
    verify(ito_lt_torrent_connected_peers(session, &page) == ITO_LT_BUSY,
           "a selected torrent exposed peers before transfer");
    auto const initial = flushes;
    verify(ito_lt_torrent_start(session) == ITO_LT_OK, "download refused");
    wait([&](auto const& view) {
        return read_back[0] && read_back[1] && view.payload_bytes == 2 * ITO_LT_BLOCK;
    });
    verify(ito_lt_torrent_connected_peers(session, &page) == ITO_LT_OK && page.count == 1,
           "expected one completed handshake");
    auto const& row = page.rows[0];
    verify(row.address.family == 4 && row.address.address[0] == 127
           && row.address.address[3] == 1 && row.address.port == peer.listen_port()
           && row.progress_ppm == 666666 && row.client_size > 0 && !row.upload_bytes_per_second,
           "connection and transfer facts disagreed");
    for (uint32_t i : {0u, 1u, 2u}) {
        uint32_t held = 0;
        verify(ito_lt_torrent_have(session, i, &held) == ITO_LT_OK && held == (i < 2 ? 1u : 0u),
               "partial download did not verify both pieces");
    }
    verify(flushes == initial, "piece verification flushed the group before pause");
    verify(ito_lt_torrent_pause(session, 1) == ITO_LT_OK, "pause refused");
    wait([](auto const& view) { return view.paused; });
    page.count = UINT32_MAX;
    verify(ito_lt_torrent_connected_peers(session, &page) == ITO_LT_BUSY
           && page.count == UINT32_MAX, "pause exposed a retired connection");
    verify(flushes > initial, "pause completed without flushing the group");
    verify(ito_lt_torrent_close(session) == ITO_LT_OK, "partial download close failed");
}
}
