// Invalid reads terminate their own request without returning even a
// prefix or permanently breaking the surrounding session.
#pragma once

#include "../length.hpp"
#include "recheck.hpp"
#include "../../../cpp/torrent/policy.hpp"
#include "../../../cpp/torrent/read_health.hpp"
#include <libtorrent/stack_allocator.hpp>
#include <cerrno>

namespace contract::torrent {
inline void malformed_reads_cannot_reuse_earlier_possession()
{
    auto const bytes = metadata();
    auto const parsed = ito::native::torrent::parse(
        reinterpret_cast<uint8_t const*>(bytes.data()), contract::abi_length(bytes.size()));
    verify(bool(parsed), "missing metadata");
    lt::aux::stack_allocator allocator;
    lt::torrent_handle const handle;
    lt::piece_index_t const piece{0};
    ito::native::disk::ReadProof proof;
    auto reject = [&](lt::read_piece_alert const& reply) {
        ito::native::torrent::ReadHealth health;
        verify(!health.suspect(piece) && !health.verify(reply, 3, *parsed, proof)
               && health.suspect(piece), "malformed read retained possession");
    };
    reject(lt::read_piece_alert(allocator, handle, piece, lt::error_code(EIO, lt::generic_category())));
    reject(lt::read_piece_alert(allocator, handle, piece, {}, 3));
    boost::shared_array<char> data(new char[3]{'a', 'b', 'c'});
    for (int size : {-1, 0, 2, 4})
        reject(lt::read_piece_alert(allocator, handle, piece, data, size));
}

inline void failed_read_is_consumed_without_overwriting_caller_memory()
{
    Paused test(true);
    auto const session = test.session;
    verify(ito_lt_torrent_pause(session, 0) == ITO_LT_OK && !test.wait().paused, "resume");
    ito_lt_disk_stats stats{};
    verify(ito_lt_torrent_disk_stats(session, &stats) == ITO_LT_OK, "enable diagnostics");
    test.host.disk[1] ^= 1;
    verify(ito_lt_torrent_request_read(session, 1, 0, 0, 0, 0) == ITO_LT_OK, "submit read");
    auto const observed = test.wait();
    verify(observed.checked && observed.needs_recheck == 1 && !test.have(),
           "inspect must report damage before a reader polls");
    auto const writes = test.host.writes;
    verify(ito_lt_torrent_piece(session, 0, test.bytes.data(), 2) == ITO_LT_INVALID
           && ito_lt_torrent_piece(session, 0, test.bytes.data(), 3) == ITO_LT_PIECE_RECHECK_REQUIRED
           && test.wait().needs_recheck == 1 && writes == test.host.writes,
           "invalid input or suspect piece submitted before reset");
    uint32_t length = 77;
    std::array<uint8_t, 3> out{1, 2, 3};
    verify(ito_lt_torrent_poll_read(session, 1, out.data(), 3, &length) == ITO_LT_PIECE_RECHECK_REQUIRED
           && ito_lt_torrent_poll_read(session, 1, nullptr, 0, &length) == ITO_LT_STALE
           && length == 77 && out == std::array<uint8_t, 3>{1, 2, 3}, "failed slot wrote bytes");
    auto const reads = test.host.reads;
    verify(ito_lt_torrent_request_read(session, 2, 0, 0, 0, 0) == ITO_LT_OK
           && ito_lt_torrent_cancel_read(session, 2) == ITO_LT_OK
           && ito_lt_torrent_poll_read(session, 2, nullptr, 0, &length) == ITO_LT_STALE
           && ito_lt_torrent_pause(session, 1) == ITO_LT_OK && test.wait().paused
           && test.host.reads == reads && !test.have(), "cancel restored suspect content");
    verify(test.wait().needs_recheck == 1, "pause cleared evidence");
    verify(ito_lt_torrent_disk_stats(session, &stats) == ITO_LT_OK
           && stats.read_requests == 1 && stats.v1_hashes == 1 && !stats.playback_drains,
           "a mismatch must count once and cancelling a known failure must not drain");
    test.reset();
    verify(!test.wait().needs_recheck && !test.have() && test.recheck() == ITO_LT_INVALID,
           "suspect piece remained in the old picker's recheck set");
    verify(ito_lt_torrent_close(session) == ITO_LT_OK, "retire");
}
}
