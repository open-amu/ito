// A high picker priority alone cannot displace a saturated request queue.
// Use an actual TCP seed and wait for observed demand before starting the clock.
#pragma once

#include "upload.hpp"
#include "../../../cpp/torrent/reads.hpp"
#include <libtorrent/peer_info.hpp>
#include <iostream>

namespace contract::torrent {
inline void a_seek_preempts_a_saturated_download_before_the_queue_drains()
{
    using namespace std::chrono;
    constexpr int rate = 1024 * 1024;
    constexpr int size = 256 * 1024;
    constexpr int count = 256;
    auto const raw = "d4:infod6:lengthi67108864e4:name1:x12:piece lengthi262144e6:pieces5120:"
        + std::string(count * 20, '\0') + "ee";
    // The disabled disk reports an all-zero digest and never touches a real file.
    auto params = ito::native::torrent::admission(ito::native::torrent::parse(
        reinterpret_cast<uint8_t const*>(raw.data()), contract::abi_length(raw.size())));
    verify(bool(params.ti), "invalid seek fixture");
    params.extensions.clear();
    params.file_priorities.front() = lt::default_priority;
    params.flags &= ~lt::torrent_flags::default_dont_download;
    params.have_pieces.resize(count, true);
    params.upload_limit = rate;
    lt::session seed(upload::settings(true));
    auto settings = upload::settings(false);
    // Leave room for TCP rate estimation to vary across hosts.
    settings.settings.set_int(lt::settings_pack::request_queue_time, 5);
    lt::session client(std::move(settings));
    auto const local = lt::make_address("127.0.0.1");
    lt::ip_filter classes;
    classes.add_rule(local, local, 1u << static_cast<unsigned>(lt::session::global_peer_class_id));
    seed.set_peer_class_filter(classes);
    auto const publisher = seed.add_torrent(params);
    params.have_pieces.clear_all();
    params.flags &= ~lt::torrent_flags::upload_mode;
    params.flags |= lt::torrent_flags::sequential_download;
    auto const download = client.add_torrent(params);
    auto const until = steady_clock::now() + seconds(30);
    auto wait = [&](auto ready, steady_clock::time_point limit, char const* failure) {
        while (!ready()) {
            verify(steady_clock::now() < limit, failure);
            client.wait_for_alert(milliseconds(10));
            std::vector<lt::alert*> alerts;
            client.pop_alerts(&alerts);
        }
    };
    wait([&] { return seed.listen_port() && publisher.status({}).is_seeding
                       && download.status({}).state == lt::torrent_status::downloading; },
         until, "loopback seed failed to start");
    download.connect_peer({local, seed.listen_port()});
    std::vector<lt::peer_info> peers;
    wait([&] {
        download.get_peer_info(peers);
        return peers.size() == 1 && peers.front().queue_bytes >= 5 * rate / 2
            && download.status({}).num_pieces >= 4;
    }, until, "ordinary download did not saturate the queue");
    lt::piece_index_t const target{count - 1};
    verify(!download.have_piece(target), "seek fixture already complete");
    for (auto const& piece : download.get_download_queue())
        verify(piece.piece_index != target, "seek target already in flight");
    ito::native::torrent::Reads reads;
    auto const start = steady_clock::now();
    verify(reads.request(download, 1, target, size, 0) == ITO_LT_OK, "seek refused");
    wait([&] { return download.have_piece(target); }, start + seconds(2),
         "seek waited for ordinary download requests");
    auto const elapsed = steady_clock::now() - start;
    std::cout << "seek queue bytes " << peers.front().queue_bytes << " held after "
              << duration_cast<milliseconds>(elapsed).count() << " ms\n";
    verify(elapsed < seconds(2), "seek waited for ordinary download requests");
    reads.cancel(download);
}
}
