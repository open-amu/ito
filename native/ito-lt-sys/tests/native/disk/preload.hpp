// The peer hook supplies hints. The real worker, host pipe and network
// callbacks decide whether a granted hint can ever become a verified hit.
#pragma once

#include "upload_cache.hpp"
#include "../../../cpp/disk/interface.hpp"

namespace contract::disk {
using Managed = ito::native::disk::Interface;

inline auto hint(Fixture& f, std::vector<lt::peer_request> const& requests = {{last, 5, 4}})
{
    auto& disk = dynamic_cast<Managed&>(*f.disk);
    return disk.preload(f.storage, f.host.upload().status().permission, requests);
}

inline void no_hint_bypasses_authority_geometry_or_pending_ordinary_work()
{
    Fixture f;
    auto& gate = f.host.upload();
    auto& disk = dynamic_cast<Managed&>(*f.disk);
    verify(!f.host.statistics().jobs && hint(f).expired() && gate.enable(grant()), "fresh disk");
    auto const held = gate.status().permission;
    verify(disk.preload(lt::storage_index_t{1}, held, {{last, 0, 1}}).expired()
           && hint(f, {}).expired() && hint(f, {{first, 0, 1}}).expired()
           && hint(f, {{last, 8, 2}}).expired(), "untrusted preview reached worker");
    verify(gate.revoke() && gate.enable(grant())
           && disk.preload(f.storage, held, {{last, 0, 1}}).expired(), "stale grant reused");
    f.disk->async_release_files(f.storage, [] {});
    auto const ticket = f.take(ITO_LT_FLUSH, 0, 0);
    verify(hint(f).expired() && f.host.complete(ticket, 1, nullptr, 0) == ITO_LT_OK
           && hint(f).expired(), "preview passed an undelivered flush");
    f.next();
    verify(!gate.status().rejected && f.host.idle() && f.host.statistics().jobs == 1
           && !f.host.statistics().upload_bytes, "ignored hint charged a peer or a read");
    f.empty();
}

inline void a_preview_uses_one_permit_and_never_counts_as_a_peer_request()
{
    Fixture f;
    auto& gate = f.host.upload();
    verify(!f.host.statistics().jobs && gate.enable(grant()), "fresh grant");
    verify(!hint(f).expired() && hint(f).expired() && !f.host.idle(), "preview admission");
    auto const ticket = f.take(ITO_LT_UPLOAD_READ, 2 * block, 9);
    for (int i = 1; i < ITO_LT_UPLOAD_JOBS; ++i) verify(bool(gate.acquire(last)), "lost permit");
    verify(!gate.acquire(last) && gate.status().pending == ITO_LT_UPLOAD_JOBS
           && gate.status().rejected == 1, "preview exceeded quota");
    for (int i = 1; i < ITO_LT_UPLOAD_JOBS; ++i) gate.release();
    bool sent = false;
    f.disk->async_read(f.storage, {last, 5, 4}, [&](auto buffer, auto error) {
        verify(buffer && !error && std::string(buffer.data(), buffer.size()) == "nine", "invalid slice");
        sent = true;
    }, lt::disk_interface::force_copy);
    verify(!f.network.poll_one() && gate.status().pending == 2
           && f.host.statistics().queued == 1, "an unverified preview escaped");
    auto const* reply = reinterpret_cast<uint8_t const*>("last-nine");
    verify(f.host.complete(ticket, 1, reply, 9) == ITO_LT_OK && !f.host.idle(), "preview not retained");
    f.next();
    f.next();
    auto const stats = f.host.statistics();
    verify(sent && f.host.idle() && hint(f).expired() && stats.upload_bytes == 9
           && !stats.upload_misses && stats.upload_hits == 1 && stats.jobs == 2,
           "a hint was charged as a demand, read twice, or produced a send");
}

inline void another_verified_piece_skips_only_the_preview_and_never_a_flush()
{
    UploadWindow cache;
    auto& f = cache.f;
    auto const before = f.host.statistics();
    constexpr int next = UploadWindow::slots;
    lt::peer_request const cold{lt::piece_index_t{next}, 0, block};
    lt::peer_request const hot{last, 0, 1};
    verify(!hint(f, {hot, cold}).expired(), "miss hidden by resident head");
    auto const ticket = f.take(ITO_LT_UPLOAD_READ, next * block, block);
    bool flushed = false;
    int sent = 0;
    auto const read = [&] {
        f.disk->async_read(f.storage, hot, [&](auto buffer, auto error) {
            verify(buffer && !error && buffer.data()[0] == 'b' && flushed == (sent == 1),
                   "wrong slice or fence order");
            ++sent;
        }, lt::disk_interface::force_copy);
    };
    read();
    f.next();
    verify(sent == 1 && !f.host.idle(), "verified neighbour blocked on a speculative read");
    f.disk->async_release_files(f.storage, [&] { flushed = true; });
    read();
    verify(!f.network.poll_one() && f.host.statistics().queued == 2, "hit crossed queued flush");
    auto data = UploadWindow::bytes(next);
    verify(f.host.complete(ticket, 1, reinterpret_cast<uint8_t const*>(data.data()), block)
           == ITO_LT_OK, "preview failed");
    f.acknowledge(ITO_LT_FLUSH);
    f.next();
    f.next();
    f.next();
    auto const after = f.host.statistics();
    verify(sent == 2 && f.host.idle() && after.jobs == before.jobs + 3
           && after.upload_bytes == before.upload_bytes + block
           && after.upload_hits == before.upload_hits + 2
           && after.upload_misses == before.upload_misses, "incorrect work accounting");
    cache.read(next, UploadWindow::Path::direct);
    cache.read(0, UploadWindow::Path::fill);
}
}
