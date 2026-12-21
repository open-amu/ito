// A logical payload index never includes implicit padding inserted by libtorrent.
#pragma once

#include <array>
#include <cstdint>
#include <filesystem>
#include <string_view>
#include <vector>

namespace probe {

inline constexpr int piece_bytes = 16 * 1024;
inline constexpr int selected_payload = 1;

struct Payload {
    char const* path;
    int size;
};

// The selected file shares its first and last v1 pieces with different neighbors.
// v2 and hybrid torrents fill those boundaries with implicit zero padding.
inline constexpr std::array<Payload, 3> payloads{{
    {"ito/a.bin", 4001},
    {"ito/b.bin", 32 * piece_bytes + 2311},
    {"ito/c.bin", piece_bytes + 859},
}};

// The expected bytes depend only on the logical file and file-relative offset.
// Invalid indices and offsets throw before any file access.
char expected_byte(int payload_index, std::int64_t offset);
std::vector<char> expected_bytes(int payload_index);

// Populate a fresh fixture directory with data/ and seed.torrent. On error
// discard the entire temporary directory before trying again.
void make_fixture(std::filesystem::path const& directory, std::string_view format);

} // namespace probe
