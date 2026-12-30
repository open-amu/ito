// Playback and peer requests compare the exact same bytes before exposure.
// Never validate a file and fetch its data a second time for delivery.
#pragma once

#include "read_proof.hpp"
#include <libtorrent/torrent_info.hpp>

namespace ito::native::disk {
inline bool matches_v1(char const* bytes, int size, lt::sha1_hash const& expected)
{
    return lt::hasher(bytes, size).final() == expected;
}

inline bool zero_padding(char const* bytes, int length, int size)
{
    return std::all_of(bytes + length, bytes + size, [](char byte) { return byte == 0; });
}

inline bool verified(lt::torrent_info const& metadata, ReadProof const& proof,
                     lt::piece_index_t piece, char const* bytes, int size,
                     PlaybackStats* stats = nullptr)
{
    auto const hashes = metadata.info_hashes();
    if (hashes.has_v1()) {
        if (stats) stats->v1();
        if (!matches_v1(bytes, size, metadata.hash_for_piece(piece))) return false;
    }
    if (hashes.has_v2()) {
        auto const length = metadata.files().piece_size2(piece);
        if (length <= 0 || length > size || !proof.matches(piece, bytes, length, stats)) return false;
        if (!zero_padding(bytes, length, size)) return false;
    }
    return hashes.has_v1() || hashes.has_v2();
}
}
