// Exercise races and negative cases that an honest loopback peer rarely emits.
#include "admission.hpp"
#include "authorization.hpp"
#include "recheck.hpp"
#include "recovery.hpp"
#include <libtorrent/disk_observer.hpp>
#include <libtorrent/hasher.hpp>
#include <array>
#include <fstream>
#include <iostream>

namespace probe::tests {
void only_authorized_slices()
{
    Fixture test;
    auto const root = test.workspace.root;
    std::string const bytes = "abcdefg" + std::string(block - 7, 'y');
    test.choose(1, false);
    test.write(0, bytes, EACCES);
    require(fs::is_empty(root), "opened files before authorization");
    test.host.authorize(root, lt::file_index_t{1});
#ifdef _WIN32
    std::error_code moved;
    fs::rename(root / "payload.bin", root / "pinned", moved);
    require(moved && !fs::exists(root / "pinned"), "permitted replacement of a live pin");
#else
    fs::rename(root / "payload.bin", root / "pinned");
    std::ofstream(root / "payload.bin") << "decoy";
#endif
    test.choose(0, false);
    test.write(0, bytes, EACCES);
    test.choose(1, true);
    test.write(2, "1234567", EINVAL);
    test.write(1, bytes);
    test.read({first, 7, 19}, {});
    test.write(0, bytes);
    test.read({first, 3, 9}, bytes.substr(3, 9));
    test.read({first, block - 1, 2}, {});
    test.disk->async_hash(test.storage, first, {}, lt::disk_interface::v1_hash,
        [&](auto piece, auto const& hash, auto const& error) {
            require(!error && piece == first && hash == lt::hasher(bytes.data(), block).final(),
                    "wrong cross-file digest");
        });
    test.next();
    test.disk->async_clear_piece(test.storage, first, [](auto) {});
    test.next();
    test.read({first, 0, 1}, {});
    std::string file(block, '\0');
#ifdef _WIN32
    std::ifstream(root / "payload.bin", std::ios::binary).read(file.data(), block);
#else
    std::ifstream(root / "pinned", std::ios::binary).read(file.data(), block);
    require(fs::file_size(root / "payload.bin") == 5, "reopened replaced pathname");
#endif
    require(file == bytes.substr(7) + bytes.substr(0, 7), "wrong payload offsets");
    auto const facts = test.host.snapshot();
    require(facts.payload_bytes == block && facts.boundary_bytes == block && facts.writes == 2,
            "incorrect split of selected and boundary bytes");
}

void hybrid_hashes_exclude_padding_only_from_v2()
{
    std::array<lt::sha256_hash, 1> v2;
    Fixture test(true);
    test.host.authorize(test.workspace.root, lt::file_index_t{0});
    test.choose(0, true);
    test.write(0, std::string(block, 'x'), EINVAL);
    require(fs::file_size(test.workspace.root / "payload.bin") == 0,
            "invalid pad modified selected payload");
    std::string const bytes = "abcdefgh" + std::string(block - 8, '\0');
    test.write(0, bytes.substr(0, 8));
    test.read({first, 0, block}, bytes);
    auto const expected = lt::hasher256(bytes.data(), 8).final();
    test.disk->async_hash(test.storage, first, v2, lt::disk_interface::v1_hash,
        [&](auto, auto const& hash, auto const& error) {
            require(!error && hash == lt::hasher(bytes.data(), block).final() && v2[0] == expected,
                    "incorrect hybrid digest");
        });
    test.next();
    test.disk->async_hash2(test.storage, first, 0, {}, [&](auto, auto const& hash, auto const& error) {
        require(!error && hash == expected, "incorrect single block digest");
    });
    test.next();
    auto const facts = test.host.snapshot();
    require(facts.payload_bytes == 8 && facts.boundary_bytes == 0 && facts.v2_hashes == 2,
            "padding persisted as data");
}

void a_multiblock_piece_requires_both_verified_blocks()
{
    lt::file_storage layout;
    for (int i = 0; i < 3; ++i) layout.add_file("fixture/" + std::to_string(i), 2 * block);
    layout.set_piece_length(2 * block);
    layout.set_num_pieces(3);
    // The span must survive worker shutdown even if a completion times out.
    std::array<lt::sha256_hash, 2> hashes;
    Fixture test(layout);
    test.host.authorize(test.workspace.root, lt::file_index_t{0});
    test.choose(0, true);
    std::string const later(block, 'y');
    test.disk->async_write(test.storage, {first, block, block}, later.data(), {}, [](auto error) {
        require(!error, "second block rejected");
    });
    test.next();
    test.read({first, block - 1, 2}, {});
    test.write(0, std::string(block, 'x'));
    test.read({first, block - 1, 2}, "xy");
    test.disk->async_hash(test.storage, first, hashes, {}, [&](auto, auto, auto error) {
        auto const expected = lt::hasher256(later.data(), block).final();
        require(!error && hashes[1] == expected && hashes[0] != hashes[1], "wrong block digests");
    });
    test.next();
    test.disk->async_clear_piece(test.storage, first, [](auto) {});
    test.next();
    test.read({first, 0, 1}, {});
    test.read({first, block, 1}, {});
}

struct Observer final : lt::disk_observer {
    int notifications = 0;
    void on_disk() override { ++notifications; }
};

void seal_drains_only_accepted_writes()
{
    Fixture test;
    test.host.authorize(test.workspace.root, lt::file_index_t{1});
    test.choose(1, true);
    auto observer = std::make_shared<Observer>();
    int writes = 0, rejected = 0, stopped = 0;
    for (int index = 0; index < 65; ++index) {
        bool const throttle = test.disk->async_write(test.storage, {first, 0, 8},
            "abcdefgh", observer, [&, index](auto const& error) {
                if (index == 64) {
                    require(error.ec.value() == ENOBUFS, "queue admitted the 65th job");
                    ++rejected;
                } else {
                    require(!error && index == writes, "lost or reordered write");
                    ++writes;
                }
            });
        require(throttle == (index >= 7 && index < 64), "wrong throttle watermark");
    }
    require(test.workspace.locked(), "unsealed directory lost its lock");
    require(test.host.snapshot().pending == 64, "accepted writes unaccounted for");
    auto const stop = [&] {
        require(writes == 64 && test.host.snapshot().closed, "early stop acknowledgement");
        ++stopped;
    };
    int releases = 0;
    for (int i = 0; i < 4; ++i)
        test.disk->async_release_files(test.storage, [&] {
            require(writes == 64, "release overtook an accepted write");
            ++releases;
        });
    test.disk->async_stop_torrent(test.storage, stop);
    require(test.host.snapshot().sealed, "full fence queue lost the stop");
    require(test.host.snapshot().peak_jobs == 69, "missing reserved stop capacity");
    try {
        test.disk->async_stop_torrent(test.storage, stop);
        require(false, "acknowledged a fence beyond the hard budget");
    } catch (std::system_error const& error) {
        require(error.code().value() == ENOBUFS, "unexpected overflow decision");
    }
    while (writes + rejected + stopped + releases < 70) test.next();
    test.disk->async_stop_torrent(test.storage, stop);
    test.next();
    require(stopped == 2, "stop did not converge");
    require(observer->notifications == 57, "missed backpressure callback");
    require(!test.workspace.locked(), "directory still locked after stop");
    test.write(0, "abcdefgh", EACCES);
    test.disk->async_release_files(test.storage, [] {});
    test.next();
    test.storage.reset();
    auto const facts = test.host.snapshot();
    require(facts.closed && facts.detached && facts.pending == 0 && facts.failures == 3 &&
            facts.stops == 2 && facts.releases == 5, "inconsistent drain observations");
}
}

int main()
{
    try {
        probe::tests::stop_waits_for_authorization();
        probe::tests::recovery_requires_all_piece_digests();
        probe::tests::only_proven_pieces_become_readable();
        probe::tests::changed_objects_cannot_inherit_coverage();
        probe::tests::a_forged_resume_bitmap_cannot_grant_access();
        probe::tests::limits_are_inclusive();
        probe::tests::no_implicit_access();
        probe::tests::only_authorized_slices();
        probe::tests::hybrid_hashes_exclude_padding_only_from_v2();
        probe::tests::a_multiblock_piece_requires_both_verified_blocks();
        probe::tests::seal_drains_only_accepted_writes();
    } catch (std::system_error const&) {
        std::cerr << "disk test system error\n";
        return 1;
    } catch (std::runtime_error const& error) {
        std::cerr << error.what() << '\n';
        return 1;
    }
}
