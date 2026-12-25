// A metadata-only v2 peer owns neither candidate. Pausing disconnects
// that peer, so a submitted piece cannot wait for its missing piece layer.
#pragma once

#include "../length.hpp"
#include "loopback.hpp"
#include "upload.hpp"
#include <libtorrent/magnet_uri.hpp>

namespace contract::torrent {
inline void an_unavailable_v2_piece_layer_leaves_no_pending_verification()
{
    using namespace std::chrono;
    lt::session peer(upload::settings(true));
    auto const raw = std::string("d4:infod9:file treed1:yd0:d6:lengthi32768e11:pieces root32:")
        + std::string(32, 'r') + "eee12:meta versioni2e4:name1:x12:piece lengthi16384eee";
    auto metadata = std::make_shared<lt::torrent_info>(
        lt::span<char const>{raw}, lt::load_torrent_limits{}, lt::from_span);
    auto params = ito::native::torrent::admission(metadata);
    params.extensions.push_back(lt::create_ut_metadata_plugin);
    auto const publisher = peer.add_torrent(params);
    auto const deadline = steady_clock::now() + seconds(8);
    while (!peer.listen_port()) {
        verify(steady_clock::now() < deadline, "metadata peer not ready");
        std::this_thread::yield();
    }
    lt::add_torrent_params identity;
    identity.info_hashes = publisher.info_hashes();
    uint64_t session = 0;
    verify(ito_lt_torrent_open_loopback(64, peer.listen_port(), &session) == ITO_LT_OK
           && admit(session, lt::make_magnet_uri(identity)) == ITO_LT_OK, "magnet rejected");
    reject_managed_transport(session);
    auto bytes = transfer();
    Block piece{};
    auto wait = [&] {
        for (;;) {
            verify(steady_clock::now() < deadline, "missing proof stalled a paused writer");
            ito_lt_request request{};
            verify(ito_lt_torrent_poll(session, &request, bytes.data(), contract::abi_length(bytes.size())) == ITO_LT_OK,
                   "missing proof broke disk service");
            if (request.ticket)
                verify(request.kind == ITO_LT_FLUSH
                       && ito_lt_torrent_complete(session, request.ticket, 1, nullptr, 0) == ITO_LT_OK,
                       "payload operation without the expected hash");
            ito_lt_snapshot view{};
            ito_lt_file file{};
            auto const result = ito_lt_torrent_inspect(session, &view, &file, 1);
            verify(result == ITO_LT_OK || result == ITO_LT_BUSY, "lost metadata");
            if (view.idle && view.checked) return view;
            std::this_thread::yield();
        }
    };
    uint32_t ready = 77;
    verify(!wait().payload_bytes
           && ito_lt_torrent_restart_ready(session, 0, &ready) == ITO_LT_OK && ready == 0
           && ito_lt_torrent_pause(session, 1) == ITO_LT_OK && wait().paused, "premature proof");
    uint8_t enabled = 1;
    verify(ito_lt_torrent_select(session, &enabled, 1) == ITO_LT_OK && wait().priorities == 2
           && ito_lt_torrent_restart_piece(session, 0, piece.data(), contract::abi_length(piece.size())) == ITO_LT_OK
           && wait().ingest == 2
           && ito_lt_torrent_restart_piece(session, 0, piece.data(), contract::abi_length(piece.size())) == ITO_LT_INVALID,
           "missing proof must consume one candidate");
    uint8_t captured[]{1, 1};
    uint32_t count = 0;
    verify(ito_lt_torrent_capture(session, captured, 2, &count) == ITO_LT_OK && count == 2
           && !captured[0] && !captured[1] && ito_lt_torrent_pause(session, 0) == ITO_LT_OK
           && !wait().paused && ito_lt_torrent_close(session) == ITO_LT_OK,
           "unverifiable bytes prevented normal resume");
}
}
