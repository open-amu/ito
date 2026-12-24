// A verified piece can serve new slices within its grant. Any mutation,
// eviction or change of grant must force the next request through disk.
#pragma once

#include "upload.hpp"
#include "layout.hpp"

namespace contract::disk {
inline void only_the_current_grant_can_reuse_an_unmodified_piece()
{
    Fixture f;
    auto& gate = f.host.upload();
    verify(gate.enable(grant()), "missing upload authorization");
    auto request = [&] {
        f.disk->async_read(f.storage, {last, 0, 4}, [](auto buffer, auto error) {
            verify(!error && buffer && std::string(buffer.data(), buffer.size()) == "last",
                   "wrong cached prefix");
            buffer.data()[0] = 'x'; // A peer buffer must not alias the cache.
        }, lt::disk_interface::force_copy);
    };
    auto fresh = [&] {
        request();
        f.supply(2 * block, "last-nine", ITO_LT_UPLOAD_READ);
        f.next();
    };
    fresh();
    request();
    f.disk->async_release_files(f.storage, [] {});
    f.acknowledge(ITO_LT_FLUSH);
    f.next();
    f.next();
    verify(gate.revoke() && gate.enable(grant()), "replacement grant failed");
    fresh();
    f.disk->async_write(f.storage, {last, 0, 9}, "last-nine", {},
        [](auto error) { verify(!error, "write failed"); });
    f.acknowledge(ITO_LT_WRITE, 2 * block, 9);
    f.next();
    fresh();
    f.disk->async_clear_piece(f.storage, last, [](auto piece) {
        verify(piece == last, "clear changed index");
    });
    f.acknowledge(ITO_LT_CLEAR, 2 * block, 9);
    f.next();
    fresh();
    verify(gate.revoke() && gate.enable(grant()), "last grant failed");
    f.disk->async_read(f.storage, {last, 0, 4}, [](auto buffer, auto error) {
        verify(error && !buffer, "old cache hid external damage after revocation");
    }, lt::disk_interface::force_copy);
    f.supply(2 * block, "last-bad!", ITO_LT_UPLOAD_READ);
    f.next();
    verify(gate.status().suspect == 1 && !f.host.failed(), "failed read lost suspicion");
}

inline void changing_piece_evicts_the_only_upload_cache_entry()
{
    auto files = sized(block, 2);
    Fixture f(files);
    lt::create_torrent torrent(files, block, lt::create_torrent::v1_only);
    std::string a(block, 'a'), b(block, 'b');
    torrent.set_hash(first, lt::hasher(a.data(), block).final());
    torrent.set_hash(last, lt::hasher(b.data(), block).final());
    auto metadata = std::make_shared<lt::torrent_info>(torrent.generate_buf(), lt::from_span);
    verify(f.host.upload().enable({metadata, {true, true}}), "missing upload authorization");
    for (auto piece : {first, last, first}) {
        auto const& expected = piece == first ? a : b;
        f.disk->async_read(f.storage, {piece, 3, 2}, [&](auto buffer, auto error) {
            verify(!error && buffer && std::string(buffer.data(), buffer.size()) == expected.substr(3, 2),
                   "wrong piece in upload cache");
        }, lt::disk_interface::force_copy);
        f.supply(piece == first ? 0 : block, expected, ITO_LT_UPLOAD_READ);
        f.next();
    }
    verify(f.host.idle(), "eviction retained an upload");
}

inline void a_write_interrupts_partial_verification_without_faulting_the_piece()
{
    auto files = sized(2 * block, 1);
    Fixture f(files);
    lt::create_torrent torrent(files, 2 * block, lt::create_torrent::v1_only);
    std::string data(2 * block, 'a');
    torrent.set_hash(first, lt::hasher(data.data(), 2 * block).final());
    auto metadata = std::make_shared<lt::torrent_info>(torrent.generate_buf(), lt::from_span);
    auto& gate = f.host.upload();
    verify(gate.enable({metadata, {true}}), "missing upload authorization");
    bool written = false;
    f.disk->async_read(f.storage, {first, 0, 1}, [&](auto buffer, auto error) {
        verify(written && !buffer && error, "interrupted fill survived a write");
    }, lt::disk_interface::force_copy);
    // One host read fills the piece. The write still runs before hashing.
    auto const ticket = f.take(ITO_LT_UPLOAD_READ, 0, 2 * block);
    f.disk->async_write(f.storage, {first, 0, 1}, "a", {}, [&](auto error) {
        verify(!error, "preempting write failed");
        written = true;
    });
    std::string stale(2 * block, 'x');
    verify(f.host.complete(ticket, 1, reinterpret_cast<uint8_t const*>(stale.data()), 2 * block)
           == ITO_LT_OK, "upload read rejected");
    f.acknowledge(ITO_LT_WRITE, 0, 1);
    f.next();
    f.next();
    verify(gate.status().enabled && gate.status().suspect < 0 && f.host.idle(),
           "discarded prefix became an upload fault");
    f.disk->async_read(f.storage, {first, 0, 1}, [](auto buffer, auto error) {
        verify(buffer && !error && buffer.data()[0] == 'a', "retry reused a discarded prefix");
    }, lt::disk_interface::force_copy);
    f.supply(0, data, ITO_LT_UPLOAD_READ);
    f.next();
}
}
