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

// A held flush forces a worker lookup without relying on thread scheduling.
struct UploadWindow {
    enum class Path { fill, direct, queued };
    static constexpr int slots = 16;
    lt::file_storage files = sized(block, slots + 1);
    Fixture f{files};
    Grant authorization;

    static std::string bytes(int index) { return std::string(block, static_cast<char>('a' + index)); }

    UploadWindow()
    {
        lt::create_torrent torrent(files, block, lt::create_torrent::v1_only);
        for (int i = 0; i <= slots; ++i)
            torrent.set_hash(lt::piece_index_t{i}, lt::hasher(bytes(i).data(), block).final());
        auto metadata = std::make_shared<lt::torrent_info>(torrent.generate_buf(), lt::from_span);
        authorization = {metadata, std::vector<bool>(slots + 1, true)};
        verify(f.host.upload().enable(authorization), "missing upload authorization");
        for (int i = 0; i < slots; ++i) read(i, Path::fill);
    }

    void read(int index, Path path)
    {
        auto const before = f.host.statistics();
        bool flushed = false;
        uint64_t ticket = 0;
        if (path == Path::queued) {
            f.disk->async_release_files(f.storage, [&] { flushed = true; });
            ticket = f.take(ITO_LT_FLUSH, 0, 0);
        }
        bool delivered = false;
        f.disk->async_read(f.storage, {lt::piece_index_t{index}, 3, 2}, [&](auto buffer, auto error) {
            verify(!delivered && !error && buffer && buffer.size() == 2
                   && buffer.data()[0] == 'a' + index && buffer.data()[1] == 'a' + index,
                   "wrong piece in upload cache");
            verify(flushed == (path == Path::queued), "upload passed a flush callback");
            buffer.data()[0] = 'x';
            delivered = true;
        }, lt::disk_interface::force_copy);
        auto const posted = f.host.statistics();
        verify(!delivered && f.host.upload().status().pending == 1, "missing upload permit");
        verify(posted.upload_hits == before.upload_hits + (path == Path::direct),
               "resident upload did not follow the expected direct path");
        if (path == Path::fill) f.supply(index * block, bytes(index), ITO_LT_UPLOAD_READ);
        if (path == Path::queued) {
            verify(posted.queued == 1 && !f.network.poll_one(), "upload skipped a held flush");
            verify(f.host.complete(ticket, 1, nullptr, 0) == ITO_LT_OK, "flush failed");
            f.next();
        }
        f.next();
        auto const after = f.host.statistics();
        bool const fill = path == Path::fill;
        verify(delivered && f.host.idle() && !f.host.failed() && !after.queued
               && after.upload_misses == before.upload_misses + fill
               && after.upload_hits == before.upload_hits + !fill
               && after.upload_bytes == before.upload_bytes + (fill ? block : 0)
               && after.jobs == before.jobs + (path == Path::queued ? 2 : int(fill)),
               "upload cache lost a callback or charged the wrong work");
    }
};

inline void direct_and_queued_hits_protect_the_touched_piece_from_eviction()
{
    using Path = UploadWindow::Path;
    for (auto hit : {Path::direct, Path::queued}) {
        UploadWindow cache;
        cache.read(0, hit);
        cache.read(UploadWindow::slots, Path::fill);
        for (int index = 0; index <= UploadWindow::slots; ++index)
            if (index != 1) cache.read(index, Path::direct);
        cache.read(1, Path::fill);
    }
}

inline void writes_and_clears_only_invalidate_the_affected_upload_piece()
{
    for (bool clear : {false, true}) {
        UploadWindow cache;
        auto& f = cache.f;
        lt::piece_index_t const changed{1};
        if (clear) {
            f.disk->async_clear_piece(f.storage, changed, [changed](auto piece) {
                verify(piece == changed, "clear changed index");
            });
            f.acknowledge(ITO_LT_CLEAR, block, block);
        } else {
            f.disk->async_write(f.storage, {changed, 0, 1}, "b", {},
                [](auto error) { verify(!error, "write failed"); });
            f.acknowledge(ITO_LT_WRITE, block, 1);
        }
        f.next();
        verify(f.host.clear_epoch() == (clear ? 1u : 0u) && f.host.statistics().write_bytes == (clear ? 0u : 1u),
               "mutation did not finish exactly once");
        // Refilling the hole must preserve even the least recently used neighbour.
        cache.read(1, UploadWindow::Path::fill);
        for (int index = 0; index < UploadWindow::slots; ++index)
            if (index != 1) cache.read(index, UploadWindow::Path::direct);
    }
}

inline void a_new_upload_grant_must_refill_every_previous_slot()
{
    // Test each slot first so a refill cannot evict a stale entry and mask a leak.
    for (int index = 0; index < UploadWindow::slots; ++index) {
        UploadWindow cache;
        auto& gate = cache.f.host.upload();
        verify(gate.revoke() && gate.enable(cache.authorization), "replacement grant failed");
        cache.read(index, UploadWindow::Path::fill);
    }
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
