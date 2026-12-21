// Checkpoint bits identify bytes to re-read. Only the independently loaded
// torrent can establish whether a full piece belongs to this download.
#pragma once

#include <libtorrent/torrent_info.hpp>

namespace probe::disk {
// Data includes any protocol padding. Missing digests and layouts outside
// the one-block fixture never grant coverage.
bool matches_piece(lt::torrent_info const& trusted, lt::piece_index_t piece,
                   lt::span<char const> data);
}
