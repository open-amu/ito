// Simulate real peer callbacks while controlling host reads. The quota
// includes handed-off buffers and never borrows playback admission.
#pragma once

#include "fixture.hpp"
#include "../../../cpp/disk/upload.hpp"
#include <libtorrent/create_torrent.hpp>
#include <libtorrent/hasher.hpp>

namespace contract::disk {
using Grant = ito::native::disk::Upload::Grant;

inline Grant grant()
{
    auto files = padded();
    lt::create_torrent torrent(files, 2 * block, lt::create_torrent::v1_only);
    torrent.set_hash(first, lt::hasher("unused", 6).final());
    torrent.set_hash(last, lt::hasher("last-nine", 9).final());
    auto const bytes = torrent.generate_buf();
    auto metadata = std::make_shared<lt::torrent_info>(bytes, lt::from_span);
    return {std::move(metadata), {false, true}};
}

inline void upload_buffers_count_until_the_peer_releases_them(void (*saturated)() = nullptr)
{
    Fixture f;
    auto& gate = f.host.upload();
    auto const initial = gate.status();
    verify(!initial.enabled && !initial.pending && !initial.rejected, "inherited upload state");
    auto denied = [](auto buffer, auto const& error) {
        verify(!buffer && error, "rejected upload returned data");
    };
    auto const tag = lt::disk_interface::force_copy;
    f.disk->async_read(f.storage, {last, 0, 9}, denied, tag);
    verify(gate.enable(grant()), "grant failed");
    f.disk->async_read(f.storage, {first, 0, block}, denied, tag);
    verify(gate.status().rejected == 2 && f.host.idle(), "unauthorized job reached storage");

    std::vector<lt::disk_buffer_holder> peers;
    auto accept = [&](auto buffer, auto const& error) {
        verify(buffer && !error && std::string(buffer.data(), buffer.size()) == "nine", "wrong bytes");
        peers.emplace_back(std::move(buffer));
    };
    auto send = [&] { f.disk->async_read(f.storage, {last, 5, 4}, accept, tag); };
    // Freeze scheduling until the complete upload backlog and playback
    // read are queued, independent of the worker's first dispatch.
    f.disk->async_release_files(f.storage, [] {});
    auto const fence = f.take(ITO_LT_FLUSH, 0, 0);
    for (unsigned i = 0; i < ITO_LT_UPLOAD_JOBS; ++i) send();
    f.disk->async_read(f.storage, {last, 5, 4}, denied, tag);
    verify(gate.status().rejected == 3 && gate.status().pending == ITO_LT_UPLOAD_JOBS
           && !f.host.failed(), "peer queue exceeded its own budget");

    f.disk->async_read(f.storage, {last, 5, 4}, [](auto buffer, auto const& error) {
        verify(buffer && !error, "playback shared upload pressure");
    });
    f.disk->async_release_files(f.storage, [] {});
    verify(f.host.complete(fence, 1, nullptr, 0) == ITO_LT_OK, "release failed");
    f.next();
    f.supply(2 * block + 5, "nine");
    f.next();
    f.supply(2 * block, "last-nine", ITO_LT_UPLOAD_READ);
    for (unsigned i = 0; i < ITO_LT_UPLOAD_JOBS; ++i) f.next();
    f.acknowledge(ITO_LT_FLUSH);
    f.next();
    verify(peers.size() == ITO_LT_UPLOAD_JOBS && !f.host.idle(), "lost handoff ownership");
    f.disk->async_read(f.storage, {last, 5, 4}, denied, tag);
    verify(gate.status().rejected == 4 && gate.status().pending == ITO_LT_UPLOAD_JOBS
           && !f.host.failed(), "freed a live peer buffer");
    // Keep every permit in a live peer buffer until the supervisor acts.
    if (saturated) saturated();
    peers.pop_back();
    send();
    f.next();
    verify(gate.revoke() && !gate.enable(grant()), "old send queue was not fenced");
    peers.clear();
    verify(f.host.idle() && gate.enable(grant()), "peer release leaked quota");
}

inline void no_stale_or_suspect_bytes_can_reach_a_peer()
{
    Fixture f;
    auto& gate = f.host.upload();
    auto request = [&] {
        f.disk->async_read(f.storage, {last, 5, 4}, [&](auto buffer, auto const& error) {
            verify(!buffer && error, "failed verification delivered data");
            verify(!gate.status().pending && f.host.idle(), "rejected upload still holds its permit");
        }, lt::disk_interface::force_copy);
    };
    verify(gate.enable(grant()), "initial grant failed");
    request();
    f.supply(2 * block, "last-nine", ITO_LT_UPLOAD_READ);
    verify(gate.revoke() && !gate.enable(grant()), "old callback retained authorization");
    f.next();
    verify(f.host.idle() && !f.host.failed() && gate.status().suspect < 0, "revocation faulted");
    // A refused pin audit withdraws the grant before returning no data.
    verify(gate.enable(grant()), "grant before refusal");
    request();
    auto const denied = f.take(ITO_LT_UPLOAD_READ, 2 * block, 9);
    verify(gate.revoke() && !gate.enable(grant()), "refusal lost its fence");
    verify(f.host.complete(denied, 0, nullptr, 0) == ITO_LT_OK, "refusal rejected");
    f.next();
    verify(f.host.idle() && !f.host.failed() && gate.status().suspect < 0
           && !gate.status().enabled, "refused upload diagnosed corruption");
    for (bool const io : {false, true}) {
        verify(gate.enable(grant()), "grant failed after recheck");
        request();
        if (io) {
            auto const ticket = f.take(ITO_LT_UPLOAD_READ, 2 * block, 9);
            verify(f.host.complete(ticket, 0, nullptr, 0) == ITO_LT_OK, "I/O failure rejected");
        } else {
            // Corruption outside the requested four bytes still fails the block.
            f.supply(2 * block, "bad!-nine", ITO_LT_UPLOAD_READ);
        }
        f.next();
        auto const status = gate.status();
        verify(status.suspect == 1 && !status.enabled && !status.pending && !gate.enable(grant())
               && f.host.idle() && !f.host.failed(), "fault did not isolate the upload");
        gate.reset();
    }
}
}
