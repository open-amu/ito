// A parked selection has no picker. Compare the exact bytes that will be
// delivered with the piece layer authenticated during metainfo inspection.
#include "policy.hpp"
#include "../disk/verification.hpp"
#include "../session/outputs.hpp"
#include <libtorrent/aux_/merkle.hpp>
#include <algorithm>
#include <cstddef>
#include <vector>

using ito::native::disjoint;

static_assert(sizeof(ito_lt_metainfo_file) == 48 && offsetof(ito_lt_metainfo_file, root) == 16);
static_assert(sizeof(ito_lt_piece_hashes) == 64 && offsetof(ito_lt_piece_hashes, v2) == 20
              && offsetof(ito_lt_piece_hashes, has_v1) == 52);

extern "C" uint32_t ito_lt_torrent_inspect_metainfo(uint8_t const* meta, uint32_t length,
    ito_lt_metainfo* result, ito_lt_metainfo_file* files, uint32_t capacity) noexcept
try {
    if (!length || length > ITO_LT_MAX_META || !capacity || capacity > ITO_LT_MAX_FILES
        || !disjoint(result, files, capacity) || !disjoint(result, meta, length)
        || !disjoint(files, capacity, meta, length)) return ITO_LT_INVALID;
    if (!ito_lt_library_version()) return ITO_LT_FAILED;
    auto const parsed = ito::native::torrent::parse_metainfo(meta, length);
    if (!parsed || static_cast<uint32_t>(parsed->num_files()) > capacity) return ITO_LT_INVALID;

    auto const& hashes = parsed->info_hashes();
    if (!hashes.has_v1() && !hashes.has_v2()) return ITO_LT_INVALID;
    ito_lt_metainfo output{};
    output.piece_length = static_cast<uint32_t>(parsed->piece_length());
    output.file_count = static_cast<uint32_t>(parsed->num_files());
    output.has_required_piece_layers = ito::native::torrent::has_required_piece_layers(*parsed);
    std::copy(hashes.v1.begin(), hashes.v1.end(), output.v1);
    std::copy(hashes.v2.begin(), hashes.v2.end(), output.v2);

    // Finish every fallible operation before publishing either output.
    auto const& layout = parsed->files();
    std::vector<ito_lt_metainfo_file> slots;
    slots.reserve(output.file_count);
    for (auto slot : layout.file_range()) {
        auto const size = static_cast<uint64_t>(layout.file_size(slot));
        ito_lt_metainfo_file item{{size, layout.pad_file_at(slot), 0}, {}};
        if (hashes.has_v2() && !item.file.padding && size) {
            auto const root = layout.root(slot);
            std::copy(root.begin(), root.end(), item.root);
        }
        slots.push_back(item);
    }
    std::copy(slots.begin(), slots.end(), files);
    *result = output;
    return ITO_LT_OK;
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_torrent_verify_piece(ito_lt_piece_hashes const* expected,
    uint8_t const* bytes, uint32_t length) noexcept
try {
    namespace disk = ito::native::disk;
    if (!length || length > ITO_LT_MAX_PIECE || !disjoint(expected, bytes, length)
        || expected->has_v1 > 1 || (!expected->has_v1 && !expected->payload)
        || expected->payload > length || expected->payload > expected->width
        || expected->width > ITO_LT_MAX_PIECE || (!expected->payload && expected->width))
        return ITO_LT_INVALID;
    if (!ito_lt_library_version()) return ITO_LT_FAILED;
    auto const* data = reinterpret_cast<char const*>(bytes);
    auto const size = static_cast<int>(length);
    if (expected->has_v1 && !disk::matches_v1(data, size,
        lt::sha1_hash(reinterpret_cast<char const*>(expected->v1))))
        return ITO_LT_PIECE_RECHECK_REQUIRED;
    if (!expected->payload) return ITO_LT_OK;

    int const payload = static_cast<int>(expected->payload);
    if (!disk::zero_padding(data, payload, size)) return ITO_LT_PIECE_RECHECK_REQUIRED;
    std::vector<lt::sha256_hash> leaves;
    leaves.reserve((expected->payload + ITO_LT_BLOCK - 1) / ITO_LT_BLOCK);
    if (!disk::read_leaves(data, payload, nullptr,
        [&](lt::sha256_hash const& leaf) { leaves.push_back(leaf); })) return ITO_LT_FAILED;
    // A short file rounds up to a power of two. A short last piece of
    // a larger file keeps the width of its siblings in the piece layer.
    int const blocks = (static_cast<int>(expected->width) + ITO_LT_BLOCK - 1) / ITO_LT_BLOCK;
    std::vector<lt::sha256_hash> scratch;
    auto const root = lt::merkle_root_scratch(leaves, lt::merkle_num_leafs(blocks), {}, scratch);
    return root == lt::sha256_hash(reinterpret_cast<char const*>(expected->v2))
        ? ITO_LT_OK : ITO_LT_PIECE_RECHECK_REQUIRED;
} catch (...) {
    return ITO_LT_FAILED;
}
