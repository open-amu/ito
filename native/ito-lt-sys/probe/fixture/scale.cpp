// Exercise libtorrent's metadata and file-priority formats entirely in memory.
// Neither parsing nor a successful round trip authorizes an Ito file reservation.
#include "layout.hpp"

#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/bencode.hpp>
#include <libtorrent/create_torrent.hpp>
#include <libtorrent/hasher.hpp>
#include <libtorrent/read_resume_data.hpp>
#include <libtorrent/torrent_info.hpp>
#include <libtorrent/write_resume_data.hpp>

#include <algorithm>
#include <array>
#include <iostream>
#include <iterator>
#include <memory>
#include <stdexcept>
#include <string>
#include <vector>

namespace {

struct Format {
    char const* label;
    lt::create_flags_t flags;
    bool v1;
    bool v2;
};

constexpr Format v1{"v1", lt::create_torrent::v1_only, true, false};
constexpr Format v2{"v2", lt::create_torrent::v2_only, false, true};
constexpr Format hybrid{"hybrid", {}, true, true};

std::string payload_path(int slot)
{
    // Fixed width keeps the v2 canonical sort identical to the v1 order.
    return "scale/" + std::to_string(10000 + slot) + ".bin";
}

lt::entry metadata(Format format, int count)
{
    // Exactly one full piece of zeros per payload. This isolates file count
    // from padding, cross-file pieces and the host's open-handle budget.
    std::array<char, probe::piece_bytes> const zeros{};
    auto const hash = lt::hasher(zeros).final();
    auto const root = lt::hasher256(zeros).final();
    lt::file_storage files;
    for (int slot = 0; slot < count; ++slot)
        files.add_file(payload_path(slot), probe::piece_bytes);
    lt::create_torrent torrent(files, probe::piece_bytes, format.flags);
    torrent.set_creation_date(0);
    if (format.v1)
        for (auto const piece : files.piece_range()) torrent.set_hash(piece, hash);
    if (format.v2)
        for (auto const file : files.file_range())
            torrent.set_hash2(file, lt::piece_index_t::diff_type{0}, root);
    return torrent.generate();
}

std::shared_ptr<lt::torrent_info> parse(lt::entry const& torrent)
{
    std::vector<char> bytes;
    lt::bencode(std::back_inserter(bytes), torrent);
    return std::make_shared<lt::torrent_info>(bytes, lt::from_span);
}

int check_selection(std::shared_ptr<lt::torrent_info> const& info, bool select_all)
{
    lt::add_torrent_params params;
    params.ti = info;
    params.info_hashes = info->info_hashes();
    auto const count = static_cast<std::size_t>(info->num_files());
    params.file_priorities.assign(count, select_all ? lt::default_priority : lt::dont_download);
    // Selecting only the last slot exposes truncation at any earlier boundary.
    params.file_priorities.back() = lt::default_priority;
    auto const bytes = lt::write_resume_data_buf(params);
    auto const replay = lt::read_resume_data(bytes);
    auto const& priorities = replay.file_priorities;
    auto const selected = std::count(priorities.begin(), priorities.end(), lt::default_priority);
    if (!replay.ti || replay.ti->info_hashes() != params.info_hashes
        || replay.ti->num_files() != info->num_files()
        || priorities != params.file_priorities || selected != (select_all ? info->num_files() : 1))
        throw std::runtime_error("selection round trip failed");
    return static_cast<int>(selected);
}

void check_manifest(Format format, int count)
{
    auto const info = parse(metadata(format, count));
    auto const hashes = info->info_hashes();
    auto const& files = info->files();
    if (hashes.has_v1() != format.v1 || hashes.has_v2() != format.v2
        || files.num_files() != count || files.num_pieces() != count)
        throw std::runtime_error("unexpected metadata shape");
    for (auto const file : files.file_range()) {
        if (files.pad_file_at(file) || files.file_size(file) != probe::piece_bytes
            || std::filesystem::path(files.file_path(file)) != payload_path(static_cast<int>(file)))
            throw std::runtime_error("file index changed");
    }
    auto const single = check_selection(info, false);
    auto const all = check_selection(info, true);
    std::cout << "format=" << format.label << " files=" << count
              << " resume_single=" << single << " resume_all=" << all << '\n';
}

void check_untrusted_paths()
{
    // Insert untrusted components after construction so only the receiving
    // parser can rewrite them. Never pass a parsed name to the filesystem.
    auto torrent = metadata(v1, 4);
    auto& files = torrent["info"]["files"].list();
    files.at(0)["path"].list() = {"..", "parent.bin"};
    files.at(1)["path"].list() = {"/absolute.bin"};
    files.at(2)["path"].list() = {"duplicate.bin"};
    files.at(3)["path"].list() = {"duplicate.bin"};
    auto const info = parse(torrent);
    auto const& parsed = info->files();
    auto path = [&](int slot) { return std::filesystem::path(parsed.file_path(lt::file_index_t{slot})); };
    if (parsed.num_files() != 4 || path(0) != "scale/_/parent.bin"
        || path(1) != "scale/absolute.bin" || path(2) != "scale/duplicate.bin"
        || path(3) != "scale/duplicate.1.bin")
        throw std::runtime_error("unexpected path rewrite");
    std::cout << "format=v1 parent=underscore absolute=slash_removed duplicate=numbered\n";
}

} // namespace

int main()
try {
    for (auto const format : {v1, v2, hybrid})
        for (int const count : {255, 256, 257, 1000, 4096, 4097})
            check_manifest(format, count);
    check_untrusted_paths();
    return 0;
} catch (...) {
    std::cerr << "manifest probe failed\n";
    return 1;
}
