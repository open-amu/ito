// A parked selection has no picker. Compare the exact bytes that will be
// delivered with the piece layer authenticated during metainfo inspection.
#include "policy.hpp"
#include "../disk/verification.hpp"
#include "../session/outputs.hpp"
#include <libtorrent/aux_/merkle.hpp>
#include <algorithm>
#include <cstddef>
#include <functional>
#include <vector>

using ito::native::disjoint;

static_assert(sizeof(ito_lt_metainfo_file) == 48 && offsetof(ito_lt_metainfo_file, root) == 16);
static_assert(sizeof(ito_lt_piece_hashes) == 64 && offsetof(ito_lt_piece_hashes, v2) == 20
              && offsetof(ito_lt_piece_hashes, has_v1) == 52);

extern "C" uint32_t ito_lt_torrent_inspect_metainfo(uint8_t const* meta, uint32_t length,
    ito_lt_metainfo* result, ito_lt_metainfo_file* files, uint32_t capacity) noexcept
try {
    if (!length || length > ITO_LT_MAX_META || !disjoint(result, meta, length))
        return ITO_LT_INVALID;
    if (capacity ? capacity > ITO_LT_MAX_TOKENS || !disjoint(result, files, capacity)
        || !disjoint(files, capacity, meta, length) : files != nullptr) return ITO_LT_INVALID;
    if (!ito_lt_library_version()) return ITO_LT_FAILED;
    ito::native::torrent::Members members;
    auto const parsed = ito::native::torrent::parse_metainfo(meta, length, members);
    if (!parsed) return ITO_LT_INVALID;
    auto const count = static_cast<uint32_t>(parsed->num_files());
    if (!capacity) {
        *result = {};
        result->file_count = count;
        return ITO_LT_OK;
    }
    if (count > capacity) return ITO_LT_INVALID;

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
        ito_lt_metainfo_file item{{size, members.hidden(slot), 0}, {}};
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

namespace {
bool valid(ito_lt_piece_hashes const& expected, uint32_t length)
{
    return length && length <= ITO_LT_MAX_PIECE && expected.has_v1 <= 1
        && (expected.has_v1 || expected.payload) && expected.payload <= length
        && expected.payload <= expected.width && expected.width <= ITO_LT_MAX_PIECE
        && (expected.payload || !expected.width);
}

bool matches_root(ito_lt_piece_hashes const& expected, lt::span<lt::sha256_hash const> leaves)
{
    // A short file rounds up to a power of two. A short last piece of
    // a larger file keeps the width of its siblings in the piece layer.
    int const blocks = (static_cast<int>(expected.width) + ITO_LT_BLOCK - 1) / ITO_LT_BLOCK;
    std::vector<lt::sha256_hash> scratch;
    auto const root = lt::merkle_root_scratch(leaves, lt::merkle_num_leafs(blocks), {}, scratch);
    return root == lt::sha256_hash(reinterpret_cast<char const*>(expected.v2));
}

// A host read failure supplies no evidence of damage.
struct Reader {
    ito_lt_piece_read read;
    void* context;
    bool failed = false;
    bool operator()(int at, int length, char* buffer)
    {
        failed = read(context, static_cast<uint32_t>(at), reinterpret_cast<uint8_t*>(buffer),
                      static_cast<uint32_t>(length)) != 1;
        return !failed;
    }
};

bool dimensions(uint32_t length, uint32_t payload, uint32_t count)
{
    return length && length <= ITO_LT_MAX_PIECE && payload <= length
        && count == ((payload ? payload : length) + ITO_LT_BLOCK - 1) / ITO_LT_BLOCK;
}
}

extern "C" uint32_t ito_lt_torrent_verify_piece(ito_lt_piece_hashes const* expected,
    uint8_t const* bytes, uint32_t length) noexcept
try {
    namespace disk = ito::native::disk;
    if (!disjoint(expected, bytes, length) || !valid(*expected, length))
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
    return matches_root(*expected, leaves) ? ITO_LT_OK : ITO_LT_PIECE_RECHECK_REQUIRED;
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_torrent_scan_piece(ito_lt_piece_hashes const* expected, uint32_t length,
    ito_lt_piece_read read, void* context, uint8_t* leaves, uint32_t count) noexcept
try {
    if (!read || !context || !ito::native::aligned(expected) || !valid(*expected, length)
        || !dimensions(length, expected->payload, count) || !disjoint(expected, leaves, count * 32))
        return ITO_LT_INVALID;
    if (!ito_lt_library_version()) return ITO_LT_FAILED;
    auto const hashes = *expected;
    auto const v1 = lt::sha1_hash(reinterpret_cast<char const*>(hashes.v1));
    Reader reader{read, context};
    ito::native::disk::BlockProof proof;
    if (!proof.scan(static_cast<int>(length), static_cast<int>(hashes.payload),
                    hashes.has_v1 ? &v1 : nullptr,
                    [&](auto data) { return matches_root(hashes, data); }, std::ref(reader)))
        return reader.failed || proof.failed() ? ITO_LT_FAILED : ITO_LT_PIECE_RECHECK_REQUIRED;
    if (proof.size() != static_cast<int>(count)) return ITO_LT_FAILED;
    proof.export_leaves(leaves);
    return ITO_LT_OK;
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_torrent_copy_piece(uint32_t length, uint32_t payload,
    uint8_t const* leaves, uint32_t count, ito_lt_piece_read read, void* context,
    uint32_t offset, uint8_t* output, uint32_t size) noexcept
try {
    if (!read || !context || !dimensions(length, payload, count)
        || !size || size > ITO_LT_MAX_READ_BYTES || size > length || offset > length - size
        || !disjoint(leaves, count * 32, output, size)) return ITO_LT_INVALID;
    if (!ito_lt_library_version()) return ITO_LT_FAILED;
    auto proof = ito::native::disk::BlockProof::from_leaves(
        static_cast<int>(length), static_cast<int>(payload), leaves, static_cast<int>(count));
    Reader reader{read, context};
    std::vector<char> cut;
    if (!proof.copy(static_cast<int>(offset), static_cast<int>(size), std::ref(reader), cut))
        return reader.failed || proof.failed() ? ITO_LT_FAILED : ITO_LT_PIECE_RECHECK_REQUIRED;
    std::copy(cut.begin(), cut.end(), output);
    return ITO_LT_OK;
} catch (...) {
    return ITO_LT_FAILED;
}
