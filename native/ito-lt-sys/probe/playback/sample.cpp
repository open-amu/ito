// Only the local source writes the fixture. Pin the full metainfo digest
// separately from the media digest so a layout drift cannot go unnoticed.
#include "sample.hpp"
#include <libtorrent/create_torrent.hpp>
#include <libtorrent/torrent_info.hpp>
#include <cstdint>
#include <filesystem>
#include <fstream>

namespace playback {
namespace {
lt::create_flags_t flags(std::string_view protocol)
{
    if (protocol == "v1") return lt::create_torrent::v1_only;
    if (protocol == "v2") return lt::create_torrent::v2_only;
    if (protocol == "hybrid") return {};
    throw std::invalid_argument("unknown playback protocol");
}
}

std::shared_ptr<lt::torrent_info> fixture(int width, std::string_view protocol, int size)
{
    std::ofstream data;
    data.exceptions(std::ios::badbit | std::ios::failbit);
    if (size == length) {
        data.open("sample.bin", std::ios::binary);
        std::string bytes(width, '\0');
        for (int offset = 0; offset < length; offset += width) {
            for (int i = 0; i < width; ++i) bytes[i] = expected(offset + i);
            data.write(bytes.data(), width);
        }
        data.close();
    } else {
        // Only the source may reuse the supervisor's read-only eight-piece file.
        namespace fs = std::filesystem;
        require(size == 8 * width && protocol == "v1");
        auto const status = fs::symlink_status("../media.bin");
        require(fs::is_regular_file(status) && status.permissions() == fs::perms::owner_read);
        fs::create_hard_link("../media.bin", "sample.bin");
        require(fs::file_size("sample.bin") == static_cast<std::uintmax_t>(size));
    }
    lt::file_storage files;
    files.add_file("sample.bin", size);
    lt::create_torrent torrent(files, width, flags(protocol));
    torrent.set_creation_date(0);
    lt::set_piece_hashes(torrent, ".");
    auto const metainfo = torrent.generate_buf();
    data.open("sample.torrent", std::ios::binary);
    data.write(metainfo.data(), static_cast<std::streamsize>(metainfo.size()));
    data.close();
    return std::make_shared<lt::torrent_info>(metainfo, lt::from_span);
}
}
