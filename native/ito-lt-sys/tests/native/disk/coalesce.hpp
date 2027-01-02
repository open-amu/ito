// Neighbours queued behind a held request share host requests up to the
// transfer limit, never across a piece, kind, gap, flush or malformed job.
// Each member keeps its own completion.
#pragma once

#include "layout.hpp"

namespace contract::disk {
inline lt::file_storage single(int piece_length, int64_t bytes)
{
    lt::file_storage layout;
    layout.add_file("single", bytes);
    layout.set_piece_length(piece_length);
    layout.set_num_pieces(static_cast<int>((bytes + piece_length - 1) / piece_length));
    return layout;
}

// Freeze the worker behind a flush so the whole queue is formed first.
inline uint64_t hold(Fixture& f)
{
    f.disk->async_release_files(f.storage, [] {});
    return f.take(ITO_LT_FLUSH, 0, 0);
}

inline void queued_reads_share_transfers_within_one_piece()
{
    constexpr int width = ITO_LT_CACHED_PIECE;
    constexpr int chunk = ITO_LT_MAX_TRANSFER;
    Fixture f(sized(width, 2));
    verify(!f.host.statistics().read_bytes, "diagnostics included earlier work");
    auto const fence = hold(f);
    std::string content(width + 2 * block, '\0');
    for (size_t i = 0; i < content.size(); ++i) content[i] = static_cast<char>(i * 7 / block);
    int completed = 0;
    auto read = [&](int64_t offset, int length) {
        int const order = completed++;
        lt::piece_index_t const piece{static_cast<int>(offset / width)};
        f.disk->async_read(f.storage, {piece, static_cast<int>(offset % width), length},
            [&, order, offset, length](auto buffer, auto const& error) {
                verify(!error && buffer && buffer.size() == length && completed == order
                       && content.compare(offset, length, buffer.data(), length) == 0,
                       "merged read lost bytes or order");
                ++completed;
            });
    };
    // One transfer and a remainder, then the last block of the piece.
    for (int at = 0; at < chunk + 2 * block; at += block) read(at, block);
    read(width - block, block);
    // Adjacent in the torrent, but the first block of the next piece.
    read(width, block);
    // Not contiguous with the previous read.
    read(width + block + 1, 7);
    int const jobs = completed;
    completed = 0;
    verify(f.host.complete(fence, 1, nullptr, 0) == ITO_LT_OK, "fence rejected");
    f.next();
    auto serve = [&](int64_t offset, uint32_t length) {
        auto const ticket = f.take(ITO_LT_READ, offset, length);
        verify(f.host.complete(ticket, 1, reinterpret_cast<uint8_t const*>(content.data() + offset),
                               length) == ITO_LT_OK, "merged read rejected");
    };
    serve(0, chunk);
    serve(chunk, 2 * block);
    serve(width - block, block);
    serve(width, block);
    serve(width + block + 1, 7);
    for (int i = 0; i < jobs; ++i) f.next();
    verify(completed == jobs && f.host.idle() && !f.host.failed(), "merged reads never retired");
    auto const stats = f.host.statistics();
    verify(stats.read_bytes == uint64_t{chunk} + 4 * block + 7, "merged reads miscounted");
}

inline void queued_writes_merge_until_a_short_block_or_flush()
{
    // One piece of two whole blocks and a nine-byte tail, then four blocks.
    constexpr int width = 4 * block;
    Fixture f(single(width, 2 * width));
    auto const fence = hold(f);
    std::string const bytes(width, 'w');
    int completed = 0;
    auto write = [&](int64_t offset, int length, lt::disk_job_flags_t flags = {}) {
        int const order = completed++;
        lt::piece_index_t const piece{static_cast<int>(offset / width)};
        f.disk->async_write(f.storage, {piece, static_cast<int>(offset % width), length},
            bytes.data(), {}, [&, order](auto const& error) {
                verify(!error && completed == order, "merged write reordered");
                ++completed;
            }, flags);
    };
    write(0, block);
    write(block, block, lt::disk_interface::flush_piece);
    write(2 * block, block);
    write(3 * block, block);
    write(width, block);
    write(width + block, block);
    int const jobs = completed;
    completed = 0;
    verify(f.host.complete(fence, 1, nullptr, 0) == ITO_LT_OK, "fence rejected");
    f.next();
    // The flag ends its batch after the flagged block.
    f.acknowledge(ITO_LT_WRITE, 0, 2 * block);
    f.acknowledge(ITO_LT_FLUSH);
    f.acknowledge(ITO_LT_WRITE, 2 * block, 2 * block);
    f.acknowledge(ITO_LT_WRITE, width, 2 * block);
    for (int i = 0; i < jobs; ++i) f.next();
    verify(completed == jobs && f.host.idle() && !f.host.failed(), "merged writes never retired");
}

inline void a_short_final_block_joins_its_neighbours()
{
    Fixture f(single(4 * block, 2 * block + 9));
    auto const fence = hold(f);
    std::string const bytes(block, 's');
    for (int at : {0, block, 2 * block}) {
        int const length = at == 2 * block ? 9 : block;
        f.disk->async_write(f.storage, {first, at, length}, bytes.data(), {},
            [](auto const& error) { verify(!error, "tail write failed"); });
    }
    verify(f.host.complete(fence, 1, nullptr, 0) == ITO_LT_OK, "fence rejected");
    f.next();
    auto const ticket = f.take(ITO_LT_WRITE, 0, 2 * block + 9);
    verify(std::string(f.data.begin(), f.data.begin() + 2 * block + 9) == std::string(2 * block + 9, 's')
           && f.host.complete(ticket, 1, nullptr, 0) == ITO_LT_OK, "merged tail lost bytes");
    for (int i = 0; i < 3; ++i) f.next();
    verify(f.host.idle() && !f.host.failed(), "merged tail never retired");
}

inline void a_failed_transfer_fails_every_member_and_never_merges_a_malformed_job()
{
    {
        Fixture f(sized(4 * block, 1));
        auto const fence = hold(f);
        int failed = 0;
        for (int at = 0; at < 3 * block; at += block)
            f.disk->async_read(f.storage, {first, at, block}, [&](auto buffer, auto const& error) {
                verify(error && !buffer, "a member survived its failed transfer");
                ++failed;
            });
        verify(f.host.complete(fence, 1, nullptr, 0) == ITO_LT_OK, "fence rejected");
        f.next();
        auto const ticket = f.take(ITO_LT_READ, 0, 3 * block);
        verify(f.host.complete(ticket, 0, nullptr, 0) == ITO_LT_OK, "host error rejected");
        for (int i = 0; i < 3; ++i) f.next();
        verify(failed == 3 && f.host.failed() && f.host.idle(), "merged failure not observable");
    }
    {
        Fixture f(sized(4 * block, 1));
        auto const fence = hold(f);
        std::string const bytes(block, 'm');
        f.disk->async_write(f.storage, {first, 0, block}, bytes.data(), {},
            [](auto const& error) { verify(!error, "valid write joined a malformed one"); });
        // An oversized write owns no copy. It must fail alone.
        f.disk->async_write(f.storage, {first, block, block + 1}, bytes.data(), {},
            [](auto const& error) { verify(bool(error), "malformed write succeeded"); });
        verify(f.host.complete(fence, 1, nullptr, 0) == ITO_LT_OK, "fence rejected");
        f.next();
        f.acknowledge(ITO_LT_WRITE, 0, block);
        f.next();
        f.next();
        verify(f.host.failed(), "malformed write not observable");
    }
}
}
