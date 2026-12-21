// Even with authentic v1 data, missing or inconsistent v2 evidence must
// leave a hybrid piece unavailable, and conversely for the v1 digest.
#pragma once

#include "fixture.hpp"
#include "../recheck.hpp"
#include <libtorrent/bencode.hpp>
#include <libtorrent/create_torrent.hpp>
#include <libtorrent/hasher.hpp>
#include <array>
#include <iterator>

namespace probe::tests {
inline void recovery_requires_all_piece_digests()
{
    using disk::matches_piece;
    lt::file_storage layout;
    layout.add_file("fixture/payload", 2 * block);
    lt::create_torrent builder(layout, block);
    std::array<char, block> data{};
    for (int i : {0, 1}) {
        data.fill(i ? 'b' : 'a');
        builder.set_hash(lt::piece_index_t{i}, lt::hasher(data).final());
        builder.set_hash2(lt::file_index_t{0}, lt::piece_index_t::diff_type{i},
                          lt::hasher256(data).final());
    }
    auto const parse = [](lt::entry const& torrent) {
        std::vector<char> bytes;
        lt::bencode(std::back_inserter(bytes), torrent);
        return lt::torrent_info(bytes, lt::from_span);
    };
    auto const description = builder.generate();
    auto trusted = parse(description);
    lt::piece_index_t const second{1};
    require(matches_piece(trusted, second, data), "valid hybrid piece rejected");
    require(!matches_piece(trusted, first, data), "wrong piece accepted");
    require(!matches_piece(trusted, trusted.end_piece(), data), "out of range piece accepted");
    require(!matches_piece(trusted, second, {data.data(), block - 1}), "short piece accepted");

    auto wrong_v1 = description;
    wrong_v1["info"]["pieces"].string().back() ^= 1;
    require(!matches_piece(parse(wrong_v1), second, data), "ignored hybrid v1 mismatch");

    auto other = data;
    other.front() ^= 1;
    builder.set_hash2(lt::file_index_t{0}, lt::piece_index_t::diff_type{1},
                      lt::hasher256(other).final());
    require(!matches_piece(parse(builder.generate()), second, data), "ignored hybrid v2 mismatch");

    // Change only the sibling digest. The piece still matches its own leaf
    // and both info hashes are unchanged, but the layer no longer authenticates.
    auto wrong_layer = description;
    auto& layers = wrong_layer["piece layers"].dict();
    require(layers.size() == 1, "expected a single layer");
    layers.begin()->second.string().at(0) ^= 1;
    auto const forged = parse(wrong_layer);
    require(forged.info_hashes() == trusted.info_hashes()
            && !matches_piece(forged, second, data), "unchecked file root");
    trusted.free_piece_layers();
    require(!matches_piece(trusted, second, data), "missing layer accepted");
}
}
