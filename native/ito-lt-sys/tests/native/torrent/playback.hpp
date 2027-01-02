// Keep one disk reply under host control to force cancellation between
// scheduling a piece and observing its untagged native completion.
#pragma once

#include "../length.hpp"
#include "recheck.hpp"
#include "../../../cpp/session/offline.hpp"
#include "../../../cpp/torrent/policy.hpp"
#include "../../../cpp/torrent/reads.hpp"
#include <libtorrent/disabled_disk_io.hpp>
#include <libtorrent/torrent_status.hpp>

namespace contract::torrent {
inline void only_outstanding_deadlines_raise_priority_and_cancellation_restores_it()
{
    auto settings = ito::native::offline_settings(64);
    settings.disk_io_constructor = lt::disabled_disk_io_constructor;
    lt::session backend(settings);
    auto const raw = "d4:infod6:lengthi65536e4:name1:x12:piece lengthi16384e6:pieces80:"
        + std::string(80, 'x') + "ee";
    auto params = ito::native::torrent::admission(ito::native::torrent::parse(
        reinterpret_cast<uint8_t const*>(raw.data()), contract::abi_length(raw.size())));
    verify(bool(params.ti), "invalid four-piece torrent");
    params.file_priorities.front() = lt::default_priority;
    params.flags &= ~(lt::torrent_flags::upload_mode | lt::torrent_flags::default_dont_download);
    params.have_pieces.resize(4, false);
    auto const handle = backend.add_torrent(params);
    auto const until = std::chrono::steady_clock::now() + std::chrono::seconds(5);
    while (handle.status({}).state != lt::torrent_status::downloading) {
        verify(std::chrono::steady_clock::now() < until, "offline picker unavailable");
        std::this_thread::yield();
    }
    ito::native::torrent::Reads reads;
    auto request = [&](int piece, int deadline) {
        auto const token = static_cast<uint64_t>(piece) + 1;
        verify(reads.request(handle, token, lt::piece_index_t{piece}, ITO_LT_BLOCK, deadline)
               == ITO_LT_OK, "missing piece demand refused");
    };
    auto check = [&](uint8_t first, uint8_t second, uint8_t third) {
        auto const levels = handle.get_piece_priorities();
        verify(levels.size() == 4 && levels[0] == lt::download_priority_t{first}
               && levels[1] == lt::download_priority_t{second}
               && levels[2] == lt::download_priority_t{third} && levels[3] == lt::default_priority
               && handle.file_priority(lt::file_index_t{0}) == lt::default_priority,
               "deadline or background priority lost");
    };
    request(0, INT32_MAX);
    request(1, 30000);
    request(2, 30000);
    check(7, 7, 7);
    request(0, 0);
    check(7, 7, 7);
    reads.cancel(handle, 1);
    check(4, 7, 7);
    reads.cancel(handle);
    check(4, 4, 4);
}

inline void cancelled_disk_work_cannot_complete_a_replacement_read()
{
    Paused test(true);
    auto const current = test.session;
    auto request = [current](uint64_t token, uint32_t deadline) {
        return ito_lt_torrent_request_read(current, token, 0, 0, 0, deadline);
    };
    uint32_t length = 71;
    auto poll = [&](uint64_t token, uint8_t* bytes = nullptr, uint32_t capacity = 0) {
        return ito_lt_torrent_poll_read(current, token, bytes, capacity, &length);
    };
    verify(request(1, 0) == ITO_LT_BUSY, "read while paused");
    verify(ito_lt_torrent_pause(current, 0) == ITO_LT_OK && !test.wait().paused,
           "resume for playback failed");
    verify(request(0, 0) == ITO_LT_INVALID && request(1, UINT32_MAX) == ITO_LT_INVALID
           && ito_lt_torrent_request_read(current, 1, 1, 0, 0, 0) == ITO_LT_INVALID
           && ito_lt_torrent_cancel_read(current, 0) == ITO_LT_INVALID
           && poll(0) == ITO_LT_INVALID && poll(1) == ITO_LT_STALE && length == 71,
           "invalid read consumed a request or wrote output");

    ito_lt_disk_stats stats{};
    verify(ito_lt_torrent_disk_stats(current, &stats) == ITO_LT_OK
           && stats.read_requests == 0 && stats.v1_hashes == 0, "late start charged previous work");
    verify(request(1, INT32_MAX) == ITO_LT_OK && request(1, 0) == ITO_LT_OK
           && poll(1) == ITO_LT_OK && !length, "deadline did not stay pending");
    auto scratch = transfer();
    ito_lt_request held{};
    auto const until = std::chrono::steady_clock::now() + std::chrono::seconds(5);
    while (!held.ticket) {
        verify(ito_lt_torrent_poll(current, &held, scratch.data(), contract::abi_length(scratch.size())) == ITO_LT_OK
               && std::chrono::steady_clock::now() < until, "no async read issued");
        std::this_thread::yield();
    }
    // Hold a real disk request across both passes of a running checkpoint.
    // A read backlog must not suppress a stable, independently held piece.
    uint32_t count = 0;
    uint8_t owned = 0;
    verify(ito_lt_torrent_capture(current, nullptr, 0, &count) == ITO_LT_OK && count == 1
           && ito_lt_torrent_capture(current, &owned, 1, &count) == ITO_LT_OK && owned == 1
           && poll(1) == ITO_LT_OK && !length, "running capture blocked or consumed an active read");
    verify(held.kind == ITO_LT_READ && request(1, 2) == ITO_LT_OK
           && ito_lt_torrent_cancel_read(current, 1) == ITO_LT_OK
           && poll(1) == ITO_LT_STALE && request(2, 1) == ITO_LT_BUSY,
           "new reader aliased retired I/O");
    verify(ito_lt_torrent_disk_stats(current, &stats) == ITO_LT_OK
           && stats.read_requests == 1 && stats.playback_drains == 0 && stats.v1_hashes == 0,
           "pending read counted as drained or verified");
    test.host.complete(current, held, scratch);
    while (request(2, 1) == ITO_LT_BUSY) {
        verify(std::chrono::steady_clock::now() < until, "retired read never drained");
        inspect(current, test.slot, &test.host);
    }
    verify(poll(2) == ITO_LT_OK && length == 0 && request(1, 0) == ITO_LT_STALE
           && ito_lt_torrent_cancel_read(current, 1) == ITO_LT_OK,
           "retired request affected the replacement");
    do {
        inspect(current, test.slot, &test.host);
        verify(poll(2) == ITO_LT_OK && std::chrono::steady_clock::now() < until,
               "pending piece never became visible");
    } while (!length);
    verify(length == 3 && test.host.reads == 3, "wrong read count or piece size");
    verify(request(2, 5) == ITO_LT_OK && test.wait().checked
           && test.host.reads == 3, "duplicate read after completion");

    verify(ito_lt_torrent_disk_stats(current, &stats) == ITO_LT_OK
           && stats.read_requests == 2 && stats.playback_drains == 1 && stats.playback_drain_ns > 0
           && stats.v1_hashes == 1 && !stats.v2_leaf_hashes && !stats.v2_proof_hashes,
           "discarded read was verified or repeated cleanup double-counted retirement");
    std::array<uint8_t, 4> out{1, 2, 3, 4};
    length = 77;
    verify(poll(2, nullptr, 3) == ITO_LT_INVALID && poll(2, out.data(), 0) == ITO_LT_INVALID
           && poll(2, out.data(), 2) == ITO_LT_INVALID && poll(2, out.data(), 4) == ITO_LT_INVALID
           && poll(2, out.data(), ITO_LT_MAX_PIECE + 1) == ITO_LT_INVALID
           && poll(2, reinterpret_cast<uint8_t*>(&length), 3) == ITO_LT_INVALID
           && ito_lt_torrent_poll_read(current, 2, nullptr, 0, nullptr) == ITO_LT_INVALID
           && length == 77 && out == std::array<uint8_t, 4>{1, 2, 3, 4},
           "invalid buffer consumed or modified a read result");
    verify(poll(2, out.data(), 3) == ITO_LT_OK && length == 3
           && out == std::array<uint8_t, 4>{'a', 'b', 'c', 4}
           && poll(2) == ITO_LT_STALE && request(2, 1) == ITO_LT_STALE,
           "read size, lifetime or single consumption broken");
    verify(request(UINT64_MAX, 0) == ITO_LT_OK && ito_lt_torrent_close(current) == ITO_LT_OK
           && request(3, 0) == ITO_LT_STALE && poll(UINT64_MAX) == ITO_LT_STALE
           && ito_lt_torrent_cancel_read(current, UINT64_MAX) == ITO_LT_STALE,
           "read survived close");
}
}
