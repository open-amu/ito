// Both the seed and the reader derive payload bytes independently of the disk.
#include "layout.hpp"

#include <libtorrent/create_torrent.hpp>
#include <libtorrent/file_storage.hpp>

#include <fstream>
#include <stdexcept>

namespace probe {
namespace {

lt::create_flags_t creation_flags(std::string_view format)
{
    if (format == "v1") return lt::create_torrent::v1_only;
    if (format == "v2") return lt::create_torrent::v2_only;
    if (format == "hybrid") return {};
    throw std::invalid_argument("unknown torrent format");
}

void write_bytes(std::filesystem::path const& path, std::vector<char> const& bytes)
{
    std::ofstream output;
    output.exceptions(std::ios::failbit | std::ios::badbit);
    output.open(path, std::ios::binary);
    output.write(bytes.data(), static_cast<std::streamsize>(bytes.size()));
    output.close();
}

} // namespace

char expected_byte(int payload_index, std::int64_t offset)
{
    auto const& payload = payloads.at(static_cast<std::size_t>(payload_index));
    if (offset < 0 || offset >= payload.size) throw std::out_of_range("invalid payload offset");
    // Reserve zero for padding. Vary the pattern across files and pieces so a
    // repeated block cannot stand in for a neighboring verified range.
    auto const sample = 37 * payload_index + offset + 17 * (offset / 127)
        + 53 * (offset / piece_bytes);
    return static_cast<char>(1 + sample % 127);
}

std::vector<char> expected_bytes(int payload_index)
{
    auto const& payload = payloads.at(static_cast<std::size_t>(payload_index));
    std::vector<char> result;
    result.reserve(static_cast<std::size_t>(payload.size));
    for (int i = 0; i < payload.size; ++i) result.push_back(expected_byte(payload_index, i));
    return result;
}

void make_fixture(std::filesystem::path const& directory, std::string_view format)
{
    auto const flags = creation_flags(format);
    auto const data = directory / "data";
    if (!std::filesystem::is_directory(std::filesystem::symlink_status(directory))
        || !std::filesystem::is_empty(directory)
        || !std::filesystem::create_directory(data)
        || !std::filesystem::create_directory(data / "ito"))
        throw std::runtime_error("expected an empty fixture directory");

    lt::file_storage files;
    for (std::size_t i = 0; i < payloads.size(); ++i) {
        auto const& payload = payloads[i];
        write_bytes(data / payload.path, expected_bytes(static_cast<int>(i)));
        files.add_file(payload.path, payload.size);
    }
    lt::create_torrent torrent(files, piece_bytes, flags);
    torrent.set_creation_date(0);
    lt::set_piece_hashes(torrent, data.u8string());
    write_bytes(directory / "seed.torrent", torrent.generate_buf());
}

} // namespace probe
