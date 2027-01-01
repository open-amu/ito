// Generate one full block with the pinned client's own writer.
// The 20-byte wire topic must never replace either full storage identity.
#pragma once

#include "../torrent/fixture.hpp"
#include <libtorrent/create_torrent.hpp>
#include <libtorrent/hasher.hpp>
#include <libtorrent/torrent_info.hpp>

namespace contract::torrent::topics {
inline ito_lt_identity select_and_identify(uint64_t owner, uint64_t size)
{
    ito_lt_file slot{};
    auto wait = [&] {
        for (unsigned i = 0; i < 1000; ++i) {
            auto const state = inspect(owner, slot, nullptr, size);
            if (state.idle) return state.priorities;
            std::this_thread::sleep_for(std::chrono::milliseconds(1));
        }
        throw std::runtime_error("selection timeout");
    };
    uint8_t const selected = 1;
    wait();
    ito_lt_identity id{};
    verify(ito_lt_torrent_select(owner, &selected, 1) == ITO_LT_OK && wait() == 2
           && ito_lt_torrent_tracker_identity(owner, &id) == ITO_LT_OK
           && id.left == size && !id.uploaded && !id.downloaded
           && std::string(reinterpret_cast<char*>(id.peer_id), 8) == "-IT0100-",
           "wire identity missing");
    return id;
}

inline void check(lt::create_flags_t flags, bool site)
{
    bool const v1 = flags != lt::create_torrent::v2_only;
    bool const v2 = flags != lt::create_torrent::v1_only;
    lt::file_storage files;
    std::string const payload(ITO_LT_BLOCK, 'x');
    files.add_file("x", ITO_LT_BLOCK);
    lt::create_torrent writer(files, ITO_LT_BLOCK, flags);
    writer.set_creation_date(0);
    writer.set_priv(site);
    if (v1) writer.set_hash(lt::piece_index_t{0}, lt::hasher(payload.data(), ITO_LT_BLOCK).final());
    if (v2) writer.set_hash2(lt::file_index_t{0}, lt::piece_index_t::diff_type{0},
                             lt::hasher256(payload.data(), ITO_LT_BLOCK).final());
    auto const bytes = writer.generate_buf();
    lt::torrent_info const peer(bytes, lt::from_span);
    auto const& hashes = peer.info_hashes();
    verify(hashes.has_v1() == v1 && hashes.has_v2() == v2 && peer.priv() == site,
           "wrong format from libtorrent");
    ito_lt_metainfo saved{};
    ito_lt_metainfo_file file{};
    auto const* data = reinterpret_cast<uint8_t const*>(bytes.data());
    auto const length = contract::abi_length(bytes.size());
    verify(peer.num_files() == 1, "unexpected layout from libtorrent");
    verify(ito_lt_torrent_inspect_metainfo(data, length, &saved, &file, 1) == ITO_LT_OK,
           !v1 ? "v2 inspect failed" : v2 ? "hybrid inspect failed" : "v1 inspect failed");
    verify(saved.has_required_piece_layers, "required piece layer absent");
    verify(std::equal(hashes.v1.begin(), hashes.v1.end(), saved.v1), "full v1 hash changed");
    verify(std::equal(hashes.v2.begin(), hashes.v2.end(), saved.v2), "full v2 hash changed");

    // Use the client's announcement order, including v1 first on a hybrid.
    lt::sha1_hash first;
    hashes.for_each([&](lt::sha1_hash const& hash, lt::protocol_version) {
        if (first.is_all_zeros()) first = hash;
    });
    verify(!first.is_all_zeros() && (!v1 || first == hashes.v1)
           && (v1 || std::equal(first.begin(), first.end(), hashes.v2.begin())),
           "unexpected libtorrent wire topic");
    uint64_t owner = 0;
    verify(ito_lt_torrent_open_trackers(128, &owner) == ITO_LT_OK, "tracker reservation");
    auto const loaded = ito_lt_torrent_load(owner, data, length);
    if (loaded != ITO_LT_OK) {
        verify(ito_lt_torrent_close(owner) == ITO_LT_OK, "failed load retained a slot");
        throw std::runtime_error(v1 ? "v1 or hybrid tracker load failed" : "pure v2 tracker load failed");
    }
    if (site) {
        for (uint32_t denied : {1u, 2u, 8u, 16u, 4u | 8u, 4u | 16u})
            verify(ito_lt_torrent_tracker_route(owner, 4, 128, 256, denied) == ITO_LT_INVALID,
                   "private metainfo admitted a public origin");
    }
    ito_lt_identity id{};
    verify(ito_lt_torrent_tracker_route(owner, 4, 128, 256, site ? 4u : 1u | 8u | 16u) == ITO_LT_OK
           && ito_lt_torrent_tracker_identity(owner, &id) == ITO_LT_BUSY,
           "wire topic disclosed before selection");
    id = select_and_identify(owner, ITO_LT_BLOCK);
    verify(std::equal(first.begin(), first.end(), id.info_hash), "wire topic differs from libtorrent");
    verify(ito_lt_torrent_tracker_route(owner, 0, 0, 0, 0) == ITO_LT_OK
           && ito_lt_torrent_tracker_identity(owner, &id) == ITO_LT_INVALID
           && ito_lt_torrent_close(owner) == ITO_LT_OK
           && ito_lt_torrent_tracker_identity(owner, &id) == ITO_LT_STALE,
           "wire identity survived withdrawal or close");
}

inline void incomplete_hybrids_have_no_wire_topic()
{
    // The pinned parser selects v1 from length/files, even when a v2
    // dictionary is missing the corresponding v1 piece hashes.
    std::string const tree = "d4:infod9:file treed1:xd0:d6:lengthi16384e11:pieces root32:"
        "0123456789abcdef0123456789abcdefeee";
    std::string const version = "12:meta versioni2e4:name1:x12:piece lengthi16384e";
    uint64_t owner = 0;
    verify(ito_lt_torrent_open_trackers(128, &owner) == ITO_LT_OK, "tracker reservation");
    for (auto const& malformed : {tree + "6:lengthi16384e" + version + "ee",
                                  tree + version + "6:pieces20:abcdefghijklmnopqrstee",
                                  tree + version + "6:piecesleee"}) {
        ito_lt_metainfo saved{};
        ito_lt_metainfo_file file{};
        auto const* bytes = reinterpret_cast<uint8_t const*>(malformed.data());
        auto const length = contract::abi_length(malformed.size());
        verify(ito_lt_torrent_inspect_metainfo(bytes, length, &saved, &file, 1) == ITO_LT_INVALID
               && load(owner, malformed) == ITO_LT_INVALID, "incomplete hybrid admitted");
    }
    auto legacy = metadata();
    legacy.insert(legacy.find("4:name"), "12:meta versioni1e");
    verify(load(owner, legacy) == ITO_LT_OK, "v1 retry after a rejected hybrid failed");
    verify(ito_lt_torrent_close(owner) == ITO_LT_OK, "malformed hybrid retained a slot");
}

inline void approved_topics_match_libtorrent_for_all_formats()
{
    incomplete_hybrids_have_no_wire_topic();
    for (bool site : {false, true}) {
        check(lt::create_torrent::v1_only, site);
        check({}, site);
        check(lt::create_torrent::v2_only, site);
    }
}
}
