// Hold a real upload ticket so admission order never depends on a sleep.
// Foreground jobs can pass queued and partially verified uploads up to a fence.
#pragma once

#include "layout.hpp"
#include "upload.hpp"
#include <libtorrent/disk_observer.hpp>

namespace contract::disk {
inline void playback_and_writes_preempt_a_full_queue_of_maximum_piece_uploads()
{
    constexpr int size = ITO_LT_CACHED_PIECE;
    auto files = sized(size, 2);
    Fixture f(files);
    lt::create_torrent torrent(files, size, lt::create_torrent::v1_only);
    std::string content(size, 'a');
    for (int i = 0; i < size; ++i) content[i] = static_cast<char>(i / block);
    torrent.set_hash(first, lt::hasher(content.data(), size).final());
    torrent.set_hash(last, lt::hasher("unused", 6).final());
    auto const bytes = torrent.generate_buf();
    auto metadata = std::make_shared<lt::torrent_info>(bytes, lt::from_span);
    verify(f.host.upload().enable({metadata, {true, false}}), "missing upload authorization");

    unsigned served = 0;
    verify(!f.host.statistics().upload_hits, "new upload cache was not empty");
    auto request = [&](int offset) {
        f.disk->async_read(f.storage, {first, offset, block}, [&, offset](auto buffer, auto error) {
            verify(!error && buffer && buffer.size() == block
                   && content.compare(offset, block, buffer.data(), block) == 0,
                   "cached upload returned the wrong slice");
            ++served;
        }, lt::disk_interface::force_copy);
    };
    request(0);
    constexpr int fill = ITO_LT_MAX_TRANSFER;
    auto ticket = f.take(ITO_LT_UPLOAD_READ, 0, fill);
    for (int i = 1; i < ITO_LT_UPLOAD_JOBS; ++i) request(i * block);
    struct Observer final : lt::disk_observer {
        void on_disk() override { verify(false, "unthrottled write woke observer"); }
    };
    bool played = false;
    f.disk->async_read(f.storage, {last, 0, 1}, [&](auto buffer, auto error) {
        verify(!error && buffer && buffer.data()[0] == 'p' && !served, "late playback");
        played = true;
    });
    auto const throttled = f.disk->async_write(f.storage, {last, 0, 1}, "w",
        std::make_shared<Observer>(), [&](auto error) {
            verify(!error && played && !served, "foreground requests reordered");
        });
    verify(!throttled, "uploads throttled a foreground write");
    bool flushed = false;
    f.disk->async_release_files(f.storage, [&] {
        verify(served == ITO_LT_UPLOAD_JOBS, "flush passed an accepted upload");
        flushed = true;
    });
    f.disk->async_read(f.storage, {last, 0, 1}, [&](auto buffer, auto error) {
        verify(flushed && !error && buffer && buffer.data()[0] == 'w', "read passed flush");
    });
    verify(f.host.complete(ticket, 1, reinterpret_cast<uint8_t const*>(content.data()), fill)
           == ITO_LT_OK, "upload read rejected");
    f.supply(size, "p");
    f.next();
    f.acknowledge(ITO_LT_WRITE, size, 1);
    f.next();

    // Exactly one 4 MiB pass, in four host reads, for all 32 requests, then
    // a cache hit at the final block. An extra read would precede the flush.
    for (int at = fill; at < size; at += fill)
        f.supply(at, content.substr(at, fill), ITO_LT_UPLOAD_READ);
    f.acknowledge(ITO_LT_FLUSH);
    for (int i = 0; i <= ITO_LT_UPLOAD_JOBS; ++i) f.next();
    f.supply(size, "w");
    f.next();
    request(size - block);
    f.next();
    verify(served == ITO_LT_UPLOAD_JOBS + 1 && f.host.idle(), "missed final block");
    auto const observed = f.host.statistics();
    verify(observed.upload_misses == 1 && observed.upload_hits == ITO_LT_UPLOAD_JOBS
           && observed.upload_bytes == size && observed.read_bytes == 2 && observed.write_bytes == 1,
           "upload reuse was counted as physical host IO");
}
}
