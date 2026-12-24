// A hash may consume only the bytes returned for its own piece. Hold the
// second read to interrupt verification before the proof or flush can escape.
#pragma once

#include "layout.hpp"
#include "../../../cpp/disk/read_proof.hpp"
#include <boost/asio/error.hpp>
#include <libtorrent/hasher.hpp>
#include <cerrno>
#include <string>
#include <vector>

namespace contract::disk {
inline void alternating_full_and_short_hashes_use_only_the_current_reply()
{
    constexpr int chunk = ITO_LT_MAX_TRANSFER;
    constexpr int width = 4 * chunk;
    constexpr int tail = chunk + 9;
    lt::file_storage layout;
    layout.add_file("payload", width + tail);
    layout.set_piece_length(width);
    layout.set_num_pieces(2);
    std::vector<lt::sha256_hash> leaves;
    Fixture f(layout);
    unsigned calls = 0;
    auto const check = [&](lt::piece_index_t piece, char fill, bool v1) {
        int const size = piece == first ? width : tail;
        std::string const bytes(size, fill);
        leaves.resize((size + block - 1) / block);
        auto const flags = v1 ? (lt::disk_interface::v1_hash | lt::disk_interface::flush_piece)
                              : lt::disk_job_flags_t{};
        auto const expected = v1 ? lt::hasher(bytes.data(), size).final() : lt::sha1_hash{};
        auto const before = calls;
        f.disk->async_hash(f.storage, piece, leaves, flags,
            [&, piece, expected](auto actual, auto digest, auto const& error) {
                verify(!error && actual == piece && digest == expected, "hash reused a prior reply");
                ++calls;
            });
        for (int at = 0; at < size; at += chunk)
            f.supply((piece == first ? 0 : width) + at, bytes.substr(at, chunk));
        if (v1) {
            auto const ticket = f.take(ITO_LT_FLUSH, 0, 0);
            verify(!f.network.poll_one() && calls == before, "hash overtook its flush");
            verify(f.host.complete(ticket, 1, nullptr, 0) == ITO_LT_OK, "flush rejected");
        }
        f.next();
        verify(calls == before + 1 && f.host.idle() && !f.host.failed(), "hash did not retire once");
        verify(f.host.proof().matches(piece, bytes.data(), size), "wrong v2 proof after reuse");
        f.empty();
    };
    check(last, 'a', true);
    check(first, 'b', true);
    check(last, 'c', false);
    check(first, 'd', false);
    check(last, 'e', true);
    verify(!f.network.poll_one(), "duplicate hash callback");
}

inline void an_interrupted_second_read_retires_once_without_a_proof_or_flush()
{
    constexpr int chunk = ITO_LT_MAX_TRANSFER;
    constexpr int width = 2 * chunk;
    std::string const candidate(width, 'p');
    auto const flags = lt::disk_interface::v1_hash | lt::disk_interface::flush_piece;
    for (bool cancel : {false, true}) {
        // Make even the unread suffix look valid. Recording the caller's
        // output span prematurely would publish a matching full proof.
        auto const leaf = lt::hasher256(candidate.data(), block).final();
        std::vector<lt::sha256_hash> leaves(width / block, leaf);
        Fixture f(sized(width, 1));
        auto const no_proof = [&] {
            return !f.host.proof().matches(first, candidate.data(), chunk)
                && !f.host.proof().matches(first, candidate.data(), width);
        };
        unsigned calls = 0;
        f.disk->async_hash(f.storage, first, leaves, flags,
            [&](auto piece, auto digest, auto const& error) {
                verify(piece == first && error && digest.is_all_zeros(), "partial hash succeeded");
                if (cancel) verify(error.ec == boost::asio::error::operation_aborted, "lost cancellation");
                else verify(error.ec.value() == EIO, "lost read failure");
                ++calls;
            });
        f.supply(0, candidate.substr(0, chunk));
        auto const ticket = f.take(ITO_LT_READ, chunk, chunk);
        verify(!f.host.idle() && !f.network.poll_one() && no_proof(), "hash escaped before second reply");
        if (cancel) f.host.cancel();
        else verify(f.host.complete(ticket, 0, nullptr, 0) == ITO_LT_OK, "read failure rejected");
        verify(f.host.complete(ticket, 1, f.data.data(), chunk) == ITO_LT_STALE, "late reply accepted");
        // Do not service any FLUSH. The error must reach the network directly.
        f.next();
        verify(f.host.idle() && f.host.failed() == !cancel, "wrong state after interrupted hash");
        if (cancel) {
            ito_lt_request request{};
            verify(f.host.poll(request, f.data.data()) == ITO_LT_STALE && !request.ticket,
                   "cancelled exchange still delivered requests");
        } else {
            f.retired();
        }
        verify(no_proof(), "partial proof escaped after interruption");
        f.disk->abort(true);
        verify(f.network.run() == 0 && calls == 1, "interrupted hash callback count");
    }
}
}
