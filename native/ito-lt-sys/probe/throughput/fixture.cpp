// Only the metadata and optional full-transfer digest reach the fixture
// cache. The same formula supplies a partial block at any byte offset.
#include "synthetic.hpp"
#include <libtorrent/create_torrent.hpp>
#include <libtorrent/hasher.hpp>
#include <libtorrent/hex.hpp>
#include <algorithm>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <stdexcept>

namespace throughput {
namespace {
// A 64-bit word is encoded in little-endian order on every platform.
// Multiplication by an odd constant keeps distinct source words distinct.
std::uint64_t word(std::uint64_t position)
{
    return (position + 1) * UINT64_C(0x9e3779b97f4a7c15);
}

// Preserve the original single-file torrent. Fixed-width names keep the
// multi-file manifest in the same order as the position-derived payload.
std::string payload_path(Fixture const& sample, int slot)
{
    if (sample.files == 1) return "sample.bin";
    return "sample/" + std::to_string(1000 + slot) + ".bin";
}
}

void fill(char* destination, std::uint64_t offset, int size)
{
    // Aligned reads dominate. Copying an integer object representation
    // avoids unaligned stores and lets the compiler vectorize the loop.
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
    if (offset % 8 == 0) {
        for (; size >= 8; size -= 8, offset += 8, destination += 8) {
            auto value = word(offset / 8);
            std::memcpy(destination, &value, sizeof(value));
        }
    }
#endif
    while (size > 0) {
        auto const start = static_cast<int>(offset % 8);
        auto const count = (std::min)(size, 8 - start);
        auto value = word(offset / 8) >> (start * 8);
        for (int i = 0; i < count; ++i, value >>= 8) *destination++ = static_cast<char>(value);
        offset += count;
        size -= count;
    }
}

void create(Fixture const& sample)
{
    lt::file_storage files;
    for (int slot = 0; slot < sample.files; ++slot)
        files.add_file(payload_path(sample, slot), sample.bytes / sample.files);
    lt::create_torrent torrent(files, sample.width, lt::create_torrent::v1_only);
    torrent.set_creation_date(0);
    std::string piece(sample.width, '\0');
    lt::hasher256 complete;
    bool const digest = sample.bytes <= (INT64_C(16) << 30);
    for (std::int64_t start = 0; start < sample.bytes; start += sample.width) {
        int const size = static_cast<int>((std::min<std::int64_t>)(sample.width, sample.bytes - start));
        fill(piece.data(), start, size);
        auto const index = lt::piece_index_t{static_cast<int>(start / sample.width)};
        torrent.set_hash(index, lt::hasher(piece.data(), size).final());
        if (digest) complete.update(piece.data(), size);
    }
    auto const bytes = torrent.generate_buf();
    std::ofstream stream;
    stream.exceptions(std::ios::badbit | std::ios::failbit);
    stream.open(sample.file, std::ios::binary);
    stream.write(bytes.data(), static_cast<std::streamsize>(bytes.size()));
    stream.close();
    std::cout << (digest ? lt::aux::to_hex(complete.final()) : "partial") << std::endl;
}

std::shared_ptr<lt::torrent_info> load(Fixture const& sample)
{
    auto metadata = std::make_shared<lt::torrent_info>(sample.file);
    if (!metadata->info_hashes().has_v1() || metadata->info_hashes().has_v2()
        || metadata->num_files() != sample.files
        || metadata->name() != (sample.files == 1 ? "sample.bin" : "sample")
        || metadata->total_size() != sample.bytes || metadata->piece_length() != sample.width
        || !metadata->trackers().empty() || !metadata->web_seeds().empty()
        || !metadata->nodes().empty())
        throw std::runtime_error("unexpected fixture metadata");
    auto const& files = metadata->files();
    for (auto const file : files.file_range()) {
        if (files.file_flags(file) || files.file_size(file) != sample.bytes / sample.files
            || std::filesystem::path(files.file_path(file)) != payload_path(sample, static_cast<int>(file)))
            throw std::runtime_error("unexpected fixture layout");
    }
    return metadata;
}
}
