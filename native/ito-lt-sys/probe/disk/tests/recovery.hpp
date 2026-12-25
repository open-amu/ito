// Existing bytes are observable only if the supervisor retained the objects,
// the checkpoint named the piece and its data matches the trusted metadata.
#pragma once

#include "fixture.hpp"
#include "../files.hpp"
#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/create_torrent.hpp>
#include <libtorrent/hasher.hpp>
#include <fstream>
#ifndef _WIN32
#include <sys/stat.h>
#endif

namespace probe::tests {
struct Saved {
    Workspace workspace;
    std::string data = std::string(block, 'x');
    lt::torrent_info trusted = metadata();
    Pieces claimed{2, true};
    Pins pins{};

    lt::torrent_info metadata() const
    {
        lt::file_storage files;
        files.add_file("fixture/payload", 2 * block);
        lt::create_torrent builder(files, block, lt::create_torrent::v1_only);
        for (auto piece : files.piece_range())
            builder.set_hash(piece, lt::hasher(data.data(), block).final());
        auto const buffer = builder.generate_buf();
        return lt::torrent_info(buffer, lt::from_span);
    }

    Saved()
    {
        auto const& root = workspace.root;
#ifdef _WIN32
        disk::Files files(root, lt::file_index_t{0});
        pins = files.pins();
        require(files.close(), "initial close failed");
#endif
        std::ofstream(root / "payload.bin", std::ios::binary) << data << data;
#ifndef _WIN32
        std::ofstream(root / "boundary.bin", std::ios::binary);
        int i = 0;
        for (auto const& path : {root, root / "payload.bin", root / "boundary.bin"}) {
            struct stat info{};
            require(::stat(path.c_str(), &info) == 0, "missing saved object");
            pins[i++] = {std::uint64_t(info.st_dev), std::uint64_t(info.st_ino)};
        }
#endif
    }
};

inline void only_proven_pieces_become_readable()
{
    for (bool truncate : {false, true}) {
        Saved saved;
        if (truncate) fs::resize_file(saved.workspace.root / "payload.bin", block + 5);
        else saved.claimed.clear_bit(lt::piece_index_t{1});
        disk::Files files(saved.workspace.root, lt::file_index_t{0}, saved.pins);
        auto const verified = files.recheck(saved.trusted, saved.claimed);
        require(verified.count() == 1 && verified[first], "incorrect recovered coverage");
        char byte = 0;
        files.read(saved.trusted.files(), {first, 0, 1}, &byte);
        require(byte == 'x', "verified bytes not available");
        try {
            files.read(saved.trusted.files(), {lt::piece_index_t{1}, 0, 1}, &byte);
            require(false, "unproven bytes readable");
        } catch (std::invalid_argument const&) {}
        require(files.close() && !saved.workspace.locked(), "recovery did not release objects");
    }
}

inline void changed_objects_cannot_inherit_coverage()
{
    for (int index : {0, 1, 2}) {
        Saved saved;
#ifdef _WIN32
        ++saved.pins[index].high;
#else
        ++saved.pins[index].inode;
#endif
        try {
            disk::Files files(saved.workspace.root, lt::file_index_t{0}, saved.pins);
            require(false, "foreign object accepted");
        } catch (std::invalid_argument const&) {}
        require(!saved.workspace.locked(), "foreign object stranded the lock");
    }
}

inline void a_forged_resume_bitmap_cannot_grant_access()
{
    Saved saved;
    saved.claimed.clear_bit(lt::piece_index_t{1});
    lt::io_context network;
    lt::settings_pack settings;
    lt::counters counters;
    Disk host;
    auto disk = host.constructor()(network, settings, counters);
    auto const& info = saved.trusted;
    auto const checked = host.recover(saved.workspace.root, saved.pins, info,
                                      lt::file_index_t{0}, saved.claimed);
    require(checked == saved.claimed, "recovery failed");
    auto storage = disk->new_torrent({info.files(), nullptr, "", lt::storage_mode_sparse,
                                      {}, info.info_hashes().get_best()}, {});
    lt::add_torrent_params forged;
    forged.info_hashes = info.info_hashes();
    forged.have_pieces = checked;
    forged.have_pieces.set_bit(lt::piece_index_t{1});
    bool rejected = false;
    disk->async_check_files(storage, &forged, {}, [&](auto status, auto error) {
        rejected = status == lt::status_t::fatal_disk_error && error;
    });
    require(network.run_one_for(std::chrono::seconds(5)) && rejected && host.snapshot().sealed,
            "accepted a changed bitmap");
    disk->async_stop_torrent(storage, [] {});
    require(network.run_one_for(std::chrono::seconds(5)) && !saved.workspace.locked(),
            "failed check stranded a lock");
}
}
