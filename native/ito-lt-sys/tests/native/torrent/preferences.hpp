// One seed has every piece. No playback deadline, prior possession or
// staggered availability can explain the first verified file.
#pragma once

#include "collection.hpp"
#include "loopback.hpp"
#include "upload.hpp"
#include <libtorrent/hasher.hpp>

namespace contract::torrent {
inline void a_lost_preference_reply_requires_the_real_picker()
{
    Paused test(false);
    auto const s = test.session;
    uint32_t matched = 2;
    verify(ito_lt_torrent_prefer_files(s, &test.enabled, 1) == ITO_LT_OK
        && ito_lt_torrent_inspect_preferences(s, &test.enabled, 1, &matched) == ITO_LT_OK
        && matched == 1, "cannot reconcile a lost reply");
    CollectionProbe::upstream(s, [](auto& backend) {
        auto const torrent = backend.get_torrents().at(0);
        torrent.piece_priority(lt::piece_index_t{0}, lt::default_priority);
        verify(torrent.piece_priority(lt::piece_index_t{0}) == lt::default_priority,
               "picker did not lose preference");
    });
    matched = 2;
    verify(ito_lt_torrent_inspect_preferences(s, &test.enabled, 1, &matched) == ITO_LT_FAILED
        && matched == 2 && ito_lt_torrent_prefer_files(s, &test.enabled, 1) == ITO_LT_FAILED
        && ito_lt_torrent_close(s) == ITO_LT_OK
        && ito_lt_torrent_inspect_preferences(s, &test.enabled, 1, &matched) == ITO_LT_STALE,
        "stale preference was accepted or retried");
}

inline void one_preferred_file_finishes_first_on_a_fresh_picker()
{
    using namespace std::chrono;
    constexpr int ordinary = 64;
    constexpr int total = ordinary + 2;
    lt::session peer(upload::settings(true));
    std::string const zero(ITO_LT_BLOCK, '\0');
    auto const digest = lt::hasher(zero.data(), ITO_LT_BLOCK).final().to_string();
    std::string raw = "d4:infod5:filesld6:lengthi1048576e4:pathl1:aee"
        "d6:lengthi16384e4:pathl1:beed6:lengthi16384e4:pathl1:ceee"
        "4:name1:x12:piece lengthi16384e6:pieces1320:";
    for (int i = 0; i < total; ++i) raw += digest;
    raw += "ee";
    auto params = ito::native::torrent::admission(ito::native::torrent::parse(
        reinterpret_cast<uint8_t const*>(raw.data()), contract::abi_length(raw.size())));
    verify(bool(params.ti), "invalid scheduling fixture");
    params.extensions.clear();
    params.extensions.push_back(lt::create_ut_metadata_plugin);
    params.file_priorities.assign(3, lt::default_priority);
    params.flags &= ~lt::torrent_flags::default_dont_download;
    params.have_pieces.resize(total, true);
    auto const seed = peer.add_torrent(params);
    auto const deadline = steady_clock::now() + seconds(10);
    while (!peer.listen_port() || !seed.status({}).is_seeding) {
        verify(steady_clock::now() < deadline, "seed not ready");
        std::this_thread::yield();
    }
    lt::add_torrent_params identity;
    identity.info_hashes = seed.info_hashes();
    uint64_t s = 0;
    verify(ito_lt_torrent_open_loopback(64, peer.listen_port(), &s) == ITO_LT_OK
           && admit(s, lt::make_magnet_uri(identity)) == ITO_LT_OK, "seed rejected");

    auto scratch = transfer();
    std::array<bool, ordinary + 1> written{};
    int writes = 0;
    auto wait = [&](auto done) {
        for (;;) {
            verify(steady_clock::now() < deadline, "ordered download stalled");
            ito_lt_request job{};
            verify(ito_lt_torrent_poll(s, &job, scratch.data(), contract::abi_length(scratch.size()))
                   == ITO_LT_OK, "disk poll failed");
            if (job.ticket) {
                uint8_t const* data = nullptr;
                if (job.kind != ITO_LT_FLUSH) {
                    auto const index = job.offset / ITO_LT_BLOCK;
                    verify(index < written.size() && job.offset % ITO_LT_BLOCK == 0
                           && job.length == ITO_LT_BLOCK, "unselected or invalid transfer");
                    if (job.kind == ITO_LT_WRITE) {
                        verify(writes || index == ordinary, "preferred file was not requested first");
                        verify(!written[index] && std::all_of(scratch.begin(), scratch.begin() + ITO_LT_BLOCK,
                            [](uint8_t b) { return b == 0; }), "unexpected payload");
                        written[index] = true;
                        ++writes;
                    } else {
                        verify(job.kind == ITO_LT_READ && written[index], "invalid hash read");
                        data = reinterpret_cast<uint8_t const*>(zero.data());
                    }
                }
                verify(ito_lt_torrent_complete(s, job.ticket, 1, data, data ? job.length : 0)
                       == ITO_LT_OK, "disk completion failed");
            }
            ito_lt_snapshot view{};
            ito_lt_file files[3]{};
            auto const result = ito_lt_torrent_inspect(s, &view, files, 3);
            verify(result == ITO_LT_OK || result == ITO_LT_BUSY, "lost picker");
            if (result == ITO_LT_OK && view.checked && done(view, files)) return;
            std::this_thread::yield();
        }
    };
    wait([](auto const& view, auto) { return view.idle; });
    uint8_t const selected[]{1, 1, 0};
    uint8_t const second[]{0, 1, 0};
    uint8_t const none[]{0, 0, 0};
    verify(ito_lt_torrent_select(s, selected, 3) == ITO_LT_OK, "selection refused");
    wait([](auto const& view, auto) { return view.idle && view.priorities == 2; });
    uint32_t observed = 9;
    auto const* overlap = reinterpret_cast<uint8_t const*>(&observed);
    verify(ito_lt_torrent_inspect_preferences(s, second, 3, nullptr) == ITO_LT_INVALID
        && ito_lt_torrent_inspect_preferences(s, overlap, 3, &observed) == ITO_LT_INVALID
        && ito_lt_torrent_inspect_preferences(s, nullptr, 3, &observed) == ITO_LT_INVALID
        && ito_lt_torrent_prefer_files(s, second, UINT32_MAX) == ITO_LT_INVALID
        && observed == 9, "preference input or output accepted");
    lt::settings_pack before;
    CollectionProbe::upstream(s, [&](auto& backend) { before = backend.get_settings(); });
    verify(ito_lt_torrent_request_read(s, 1, ordinary, 0, 0, 0) == ITO_LT_OK
        && ito_lt_torrent_prefer_files(s, second, 3) == ITO_LT_OK
        && ito_lt_torrent_inspect_preferences(s, second, 3, &observed) == ITO_LT_OK && observed,
        "preference not installed");
    CollectionProbe::upstream(s, [](auto& backend) {
        verify(backend.get_torrents().at(0).piece_priority(lt::piece_index_t{ordinary})
            == lt::top_priority, "preference displaced a playback deadline");
    });
    verify(ito_lt_torrent_cancel_read(s, 1) == ITO_LT_OK, "playback cancellation");
    CollectionProbe::upstream(s, [](auto& backend) {
        using sp = lt::settings_pack;
        auto const settings = backend.get_settings();
        verify(!settings.get_int(sp::initial_picker_threshold)
            && !settings.get_int(sp::whole_pieces_threshold) && !settings.get_bool(sp::auto_sequential),
            "ordinary picking can skip the preferred file");
        auto const ranks = backend.get_torrents().at(0).get_piece_priorities();
        verify(ranks.size() == total && ranks[0] == lt::default_priority
            && ranks[ordinary] == lt::download_priority_t{6}
            && ranks[ordinary + 1] == lt::dont_download, "incorrect picker order");
    });
    verify(ito_lt_torrent_start(s) == ITO_LT_OK, "download refused");
    wait([&](auto const& view, auto files) {
        verify(!view.paused && view.priorities == 2 && files[0].enabled && files[1].enabled
            && !files[2].enabled, "preference changed the selection");
        uint32_t held = 0;
        verify(ito_lt_torrent_have(s, ordinary, &held) == ITO_LT_OK, "preferred piece unknown");
        verify(writes < ordinary + 1 || held, "ordinary file finished first");
        return held == 1;
    });
    verify(ito_lt_torrent_prefer_files(s, none, 3) == ITO_LT_OK
        && ito_lt_torrent_inspect_preferences(s, none, 3, &observed) == ITO_LT_OK && observed,
        "live change needed reselection or a pause");
    CollectionProbe::upstream(s, [&](auto& backend) {
        using sp = lt::settings_pack;
        auto const restored = backend.get_settings();
        verify(before.get_int(sp::initial_picker_threshold) == restored.get_int(sp::initial_picker_threshold)
            && before.get_int(sp::whole_pieces_threshold) == restored.get_int(sp::whole_pieces_threshold)
            && before.get_bool(sp::auto_sequential) == restored.get_bool(sp::auto_sequential),
            "ordinary settings not restored");
    });
    wait([&](auto const& view, auto) {
        return view.idle && writes == ordinary + 1
            && view.payload_bytes == (ordinary + 1) * ITO_LT_BLOCK;
    });
    for (uint32_t i = 0; i != total; ++i) {
        uint32_t held = 9;
        verify(ito_lt_torrent_have(s, i, &held) == ITO_LT_OK && held == uint32_t(i <= ordinary),
               "unselected piece downloaded or selected piece lost");
    }
    verify(ito_lt_torrent_close(s) == ITO_LT_OK, "ordered download close failed");
}
}
