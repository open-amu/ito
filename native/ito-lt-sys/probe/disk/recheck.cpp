// v1 covers the entire piece. v2 authenticates only the non-padding prefix
// and its digest must belong to the file root committed by the info dictionary.
#include "recheck.hpp"
#include "../../cpp/disk/leaf.hpp"
#include <libtorrent/aux_/merkle.hpp>
#include <libtorrent/hasher.hpp>
#include <algorithm>
#include <vector>

namespace probe::disk {
namespace {
bool matches_v2(lt::torrent_info const& trusted, lt::piece_index_t piece,
                lt::span<char const> data)
{
    auto const& files = trusted.files();
    auto const file = files.file_index_at_piece(piece);
    if (files.pad_file_at(file) || files.file_offset(file) % files.piece_length() != 0)
        return false;
    int const length = files.piece_size2(piece);
    if (length <= 0 || length > data.size()
        || !std::all_of(data.begin() + length, data.end(), [](char c) { return c == 0; }))
        return false;

    lt::sha256_hash digest;
    if (!ito::native::disk::v2_leaf(data.data(), length, digest)) return false;
    int const count = files.file_num_pieces(file);
    if (count == 1) return digest == files.root(file);

    // The torrent_info parser checks the shape of piece layers. Verify the
    // root as load_torrent_file does before accepting any leaf from a layer.
    auto const layer = trusted.piece_layer(file);
    int const index = static_cast<int>(piece - files.piece_index_at_file(file));
    constexpr auto width = lt::sha256_hash::size();
    if (index < 0 || index >= count || layer.size() != std::int64_t(count) * width)
        return false;
    std::vector<lt::sha256_hash> leaves;
    leaves.reserve(count);
    for (auto ptr = layer.begin(); ptr != layer.end(); ptr += width) leaves.emplace_back(ptr);
    return leaves[index] == digest && lt::merkle_root(leaves) == files.root(file);
}
}

bool matches_piece(lt::torrent_info const& trusted, lt::piece_index_t piece,
                   lt::span<char const> data)
{
    if (!trusted.is_valid() || trusted.piece_length() != lt::default_block_size
        || piece < lt::piece_index_t{} || piece >= trusted.end_piece()
        || !data.data() || data.size() != trusted.piece_size(piece))
        return false;
    auto const hashes = trusted.info_hashes();
    if (hashes.has_v1() && lt::hasher(data).final() != trusted.hash_for_piece(piece))
        return false;
    return hashes.has_v2() ? matches_v2(trusted, piece, data) : hashes.has_v1();
}
}
