// The admission limits belong only to this controlled experiment. The production
// protocol must negotiate a manifest and budgets before authorizing any files.
#pragma once

#include "fixture.hpp"
#include <libtorrent/add_torrent_params.hpp>
#include <fstream>

namespace probe::tests {
inline void layout_limit(int files, int bytes, int piece_bytes, bool allowed)
{
    lt::file_storage layout;
    for (int i = 1; i < files; ++i) layout.add_file("layout/" + std::to_string(i), 1);
    layout.add_file("layout/last", bytes - files + 1);
    layout.set_piece_length(piece_bytes);
    layout.set_num_pieces(1 + (bytes - 1) / piece_bytes);
    lt::io_context network;
    lt::settings_pack settings;
    lt::counters counters;
    Disk host;
    auto disk = host.constructor()(network, settings, counters);
    disk->async_check_files(lt::storage_index_t{}, nullptr, {}, [](auto status, auto const& error) {
        require(status == lt::status_t::fatal_disk_error && error, "accepted unregistered storage");
    });
    require(network.run_one_for(std::chrono::seconds(5)), "missing initial refusal");
    auto storage = disk->new_torrent({layout, nullptr, "", lt::storage_mode_sparse, {}, {}}, {});
    bool completed = false;
    disk->async_check_files(storage, nullptr, {}, [&](auto status, auto const& error) {
        require((status == lt::status_t::no_error) == allowed && bool(error) != allowed,
                "wrong layout decision");
        completed = true;
    });
    require(network.run_one_for(std::chrono::seconds(5)) && completed, "missing layout decision");
}

inline void limits_are_inclusive()
{
    layout_limit(4096, 4096, block, true);
    layout_limit(4097, 4097, block, false);
    layout_limit(1, 64 << 20, block, true);
    layout_limit(1, (64 << 20) + 1, block, false);
    layout_limit(1, 1, 4 << 20, true);
    layout_limit(1, 1, (4 << 20) + 1, false);
    layout_limit(1, 1, (4 << 20) + block, false);
    Fixture test;
    test.host.authorize(test.workspace.root, lt::file_index_t{1});
    test.choose(1, true);
    test.write(0, std::string(block, 'x'));
    test.write(0, std::string(block + 1, 'x'), EINVAL);
    test.write(0, "", EINVAL);
}

inline void reject_resume(lt::add_torrent_params const& resume)
{
    Fixture test(false, false);
    test.disk->async_check_files(test.storage, &resume, {}, [](auto status, auto const& error) {
        require(status == lt::status_t::fatal_disk_error && error, "accepted unverified data");
    });
    test.next();
    try {
        test.host.authorize(test.workspace.root, lt::file_index_t{1});
        require(false, "authorized nonempty storage");
    } catch (std::logic_error const&) {}
    test.read({first, 0, 8}, {});
    require(fs::is_empty(test.workspace.root), "touched output of unverified resume");
}

inline void no_implicit_access()
{
    lt::add_torrent_params resume;
    resume.flags |= lt::torrent_flags::seed_mode;
    reject_resume(resume);
    resume.flags &= ~lt::torrent_flags::seed_mode;
    resume.have_pieces.resize(3, true);
    reject_resume(resume);
    resume.have_pieces.clear();
    resume.verified_pieces.resize(3, true);
    reject_resume(resume);
    resume.verified_pieces.clear();
    resume.unfinished_pieces[first].resize(1, true);
    reject_resume(resume);

    Fixture test;
    auto const root = test.workspace.root;
    auto const victim = root / "unmanaged";
    std::ofstream(victim) << "untouched";
#ifdef _WIN32
    // Ordinary Windows accounts cannot assume symlink privileges.
    fs::create_hard_link(victim, root / "payload.bin");
#else
    fs::create_symlink(victim, root / "payload.bin");
#endif
    try {
        test.host.authorize(root, lt::file_index_t{1});
        require(false, "followed preexisting link");
    } catch (std::system_error const&) {}
    require(!test.workspace.locked(), "failed authorization leaked a lock");
    require(fs::file_size(victim) == 9, "preexisting object modified");
    test.choose(1, false);
    test.write(0, "12345678", EACCES);
}
}
