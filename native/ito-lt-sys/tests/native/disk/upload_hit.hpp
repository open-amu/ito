// A cached slice can avoid the worker only while its grant and ordering
// are unambiguous. Network delivery still owns a separate upload permit.
#pragma once

#include "upload.hpp"
#include <boost/asio/error.hpp>
#include <limits>

namespace contract::disk {
inline void prime_upload(Fixture& f)
{
    verify(f.host.upload().enable(grant()) && !f.host.statistics().jobs, "initial upload grant");
    f.disk->async_read(f.storage, {last, 0, 4}, [](auto buffer, auto error) {
        verify(!error && buffer && std::string(buffer.data(), buffer.size()) == "last",
               "incorrect upload prefix");
    }, lt::disk_interface::force_copy);
    f.supply(2 * block, "last-nine", ITO_LT_UPLOAD_READ);
    f.next();
    auto const stats = f.host.statistics();
    verify(f.host.checked() && f.host.idle() && !f.host.failed() && stats.jobs == 1
           && stats.upload_misses == 1 && !stats.upload_hits && stats.upload_bytes == 9,
           "cold upload did not use one worker read");
}

inline void posted_and_held_upload_hits_skip_the_worker_but_keep_their_permits()
{
    Fixture f;
    prime_upload(f);
    auto& gate = f.host.upload();
    std::vector<lt::disk_buffer_holder> peers;
    auto const request = [&] {
        f.disk->async_read(f.storage, {last, 5, 4}, [&](auto buffer, auto error) {
            verify(!error && buffer && std::string(buffer.data(), buffer.size()) == "nine",
                   "peer buffer aliased a prior upload");
            buffer.data()[0] = 'x';
            peers.emplace_back(std::move(buffer));
        }, lt::disk_interface::force_copy);
    };
    request();
    verify(peers.empty() && !f.host.idle() && gate.status().pending == 1,
           "upload ran inline or skipped its reservation");
    f.next();
    // A released disk job and a buffer held by the network have distinct
    // lifetimes. The latter must not force the next slice onto the worker.
    for (unsigned i = 1; i < ITO_LT_UPLOAD_JOBS; ++i) request();
    verify(peers.size() == 1 && gate.status().pending == ITO_LT_UPLOAD_JOBS,
           "posted hits escaped the upload budget");
    unsigned rejected = 0;
    f.disk->async_read(f.storage, {last, 5, 4}, [&](auto buffer, auto error) {
        verify(!buffer && error.ec == boost::asio::error::operation_aborted,
               "cached hit exceeded the upload budget");
        ++rejected;
    }, lt::disk_interface::force_copy);
    verify(rejected == 1 && gate.status().rejected == 1, "excess cached request was not rejected");
    for (unsigned i = 1; i < ITO_LT_UPLOAD_JOBS; ++i) f.next();
    f.empty();
    auto const stats = f.host.statistics();
    verify(peers.size() == ITO_LT_UPLOAD_JOBS && gate.status().pending == peers.size()
           && !stats.queued && stats.jobs == 1 && stats.upload_hits == ITO_LT_UPLOAD_JOBS
           && stats.upload_misses == 1 && stats.upload_bytes == 9,
           "cached uploads returned to the worker or lost a reservation");
    peers.clear();
    verify(f.host.idle() && !f.host.failed() && !f.network.poll_one(), "upload permit leaked");
}

inline void revocation_rejects_a_posted_upload_hit_before_handoff()
{
    Fixture f;
    prime_upload(f);
    auto& gate = f.host.upload();
    unsigned calls = 0;
    f.disk->async_read(f.storage, {last, 1, 3}, [&](auto buffer, auto error) {
        verify(!buffer && error.ec == boost::asio::error::operation_aborted
               && !gate.status().pending && f.host.idle(), "revoked hit escaped its grant");
        ++calls;
    }, lt::disk_interface::force_copy);
    verify(!calls && gate.status().pending == 1 && gate.revoke() && !gate.enable(grant()),
           "posted upload did not fence a replacement grant");
    f.next();
    auto const stats = f.host.statistics();
    verify(calls == 1 && stats.jobs == 1 && stats.upload_hits == 1 && stats.upload_bytes == 9
           && !f.host.failed() && gate.status().suspect < 0 && gate.enable(grant()),
           "revoked hit leaked its permit or faulted the piece");
    f.disk->async_read(f.storage, {last, 1, 3}, [](auto buffer, auto error) {
        verify(!error && buffer && std::string(buffer.data(), buffer.size()) == "ast",
               "replacement grant failed");
    }, lt::disk_interface::force_copy);
    f.supply(2 * block, "last-nine", ITO_LT_UPLOAD_READ);
    f.next();
    verify(f.host.idle() && f.host.statistics().upload_misses == 2 && !f.network.poll_one(),
           "replacement grant reused a revoked piece");
}

inline void a_cached_upload_waits_for_the_earlier_flush_and_its_callback()
{
    Fixture f;
    prime_upload(f);
    bool flushed = false;
    unsigned served = 0;
    f.disk->async_release_files(f.storage, [&] { flushed = true; });
    auto const ticket = f.take(ITO_LT_FLUSH, 0, 0);
    f.disk->async_read(f.storage, {last, 8, 1}, [&](auto buffer, auto error) {
        verify(flushed && !error && buffer && buffer.size() == 1 && buffer.data()[0] == 'e',
               "cached upload passed the flush callback");
        ++served;
    }, lt::disk_interface::force_copy);
    auto const blocked = f.host.statistics();
    verify(blocked.jobs == 2 && blocked.queued == 1 && !blocked.upload_hits
           && !flushed && !served && !f.network.poll_one(), "cache hit crossed a held flush");
    verify(f.host.complete(ticket, 1, nullptr, 0) == ITO_LT_OK, "flush reply rejected");
    f.next();
    f.next();
    auto const stats = f.host.statistics();
    verify(served == 1 && f.host.idle() && !f.host.failed() && stats.jobs == 3
           && !stats.queued && stats.upload_hits == 1 && stats.upload_bytes == 9,
           "queued upload did not reuse the piece after the flush");
}

inline void a_queued_mutation_prevents_a_hit_on_the_previous_verified_bytes()
{
    for (bool clear : {false, true}) {
        Fixture f;
        prime_upload(f);
        // While the fence is held the worker cannot have invalidated the
        // old piece. The upload must still wait for the earlier mutation.
        bool flushed = false;
        bool changed = false;
        bool refused = false;
        f.disk->async_release_files(f.storage, [&] { flushed = true; });
        auto const ticket = f.take(ITO_LT_FLUSH, 0, 0);
        if (clear) {
            f.disk->async_clear_piece(f.storage, last, [&](auto piece) {
                verify(flushed && piece == last, "clear passed flush");
                changed = true;
            });
        } else {
            f.disk->async_write(f.storage, {last, 0, 9}, "bad!-nine", {}, [&](auto error) {
                verify(flushed && !error, "write passed flush");
                changed = true;
            });
        }
        f.disk->async_read(f.storage, {last, 5, 4}, [&](auto buffer, auto error) {
            verify(changed && !buffer && error.ec == boost::asio::error::operation_aborted,
                   "stale slice survived mutation");
            refused = true;
        }, lt::disk_interface::force_copy);
        auto const blocked = f.host.statistics();
        verify(blocked.jobs == 2 && blocked.queued == 2 && !blocked.upload_hits
               && !refused && !f.network.poll_one(), "cache hit passed a queued mutation");
        verify(f.host.complete(ticket, 1, nullptr, 0) == ITO_LT_OK, "flush reply rejected");
        f.next();
        f.acknowledge(clear ? ITO_LT_CLEAR : ITO_LT_WRITE, 2 * block, 9);
        f.next();
        // The requested suffix still matches. Only a full reread detects
        // the changed prefix and withdraws authorization.
        f.supply(2 * block, "bad!-nine", ITO_LT_UPLOAD_READ);
        f.next();
        auto const stats = f.host.statistics();
        auto const status = f.host.upload().status();
        verify(refused && !status.enabled && status.suspect == 1 && !status.pending
               && f.host.idle() && !f.host.failed() && stats.jobs == 4 && !stats.upload_hits
               && stats.upload_misses == 2 && stats.upload_bytes == 18 && !f.network.poll_one(),
               "mutated upload did not trigger one fresh verification");
    }
}

inline void a_reentrant_upload_cannot_skip_an_unfinished_disk_callback()
{
    Fixture f;
    prime_upload(f);
    bool returned = false;
    bool served = false;
    // The worker has left the flush, but its network credit is still held.
    f.disk->async_release_files(f.storage, [&] {
        f.disk->async_read(f.storage, {last, 0, 1}, [&](auto buffer, auto error) {
            verify(returned && !error && buffer && buffer.size() == 1 && buffer.data()[0] == 'l',
                   "cache hit escaped a reentrant upload");
            served = true;
        }, lt::disk_interface::force_copy);
        returned = true;
    });
    f.acknowledge(ITO_LT_FLUSH);
    f.next();
    f.next();
    auto const stats = f.host.statistics();
    verify(served && f.host.idle() && !f.host.failed() && stats.jobs == 3
           && stats.upload_hits == 1 && stats.upload_bytes == 9,
           "reentrant upload skipped a live disk credit");
}

inline void a_verified_piece_cannot_authorize_another_storage_or_an_invalid_range()
{
    Fixture f;
    prime_upload(f);
    unsigned rejected = 0;
    auto const deny = [&](lt::storage_index_t storage, lt::peer_request request) {
        auto const before = rejected;
        f.disk->async_read(storage, request, [&](auto buffer, auto error) {
            verify(!buffer && error.ec == boost::asio::error::operation_aborted,
                   "invalid upload returned a cached slice");
            ++rejected;
        }, lt::disk_interface::force_copy);
        if (rejected == before) f.next();
        f.empty();
        auto const stats = f.host.statistics();
        auto const status = f.host.upload().status();
        verify(rejected == before + 1 && status.enabled && !status.pending && status.suspect < 0
               && f.host.idle() && !f.host.failed() && !stats.upload_hits
               && stats.upload_misses == 1 && stats.upload_bytes == 9,
               "invalid upload changed the verified piece or its grant");
    };
    deny(lt::storage_index_t{1}, {last, 5, 4});
    for (auto range : {lt::peer_request{last, -1, 1}, {last, 0, 0}, {last, 0, -1},
                       {last, 8, 2}, {last, 9, 1}, {last, std::numeric_limits<int>::max(), 1}})
        deny(f.storage, range);
    f.disk->async_read(f.storage, {last, 0, 9}, [](auto buffer, auto error) {
        verify(!error && buffer && std::string(buffer.data(), buffer.size()) == "last-nine",
               "valid upload failed after rejected requests");
    }, lt::disk_interface::force_copy);
    f.next();
    verify(f.host.idle() && f.host.statistics().upload_hits == 1 && !f.network.poll_one(),
           "valid hit lost after rejected requests");
}
}
