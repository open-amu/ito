// Block the disk rendezvous and make physical closure unverifiable. The
// network worker must be joined before a later observer can prove closure.
#pragma once

#include "../length.hpp"
#include "../torrent/fixture.hpp"
#include "../../../cpp/torrent/registry.hpp"
#include "../../../cpp/torrent/transport.hpp"
#include <libtorrent/torrent_status.hpp>
#include <optional>

namespace contract::torrent {
inline void a_retired_slot_can_only_confirm_closure_or_be_released()
{
    using namespace ito::native::torrent;
    uint64_t owner = 0;
    verify(ito_lt_torrent_open_trackers(128, &owner) == ITO_LT_OK, "retirement fixture");
    // A failure before the only add leaves no handle to verify. The same
    // join path must fail all later calls without dereferencing the session.
    verify(torrents().call(owner, [](Owner& live) {
        return live.call([](Owner&) { return ITO_LT_FAILED; });
    }) == ITO_LT_FAILED, "missing injected failure");

    ito_lt_route route{{4, 5, 6}, 31, 1, 1, 1, 1, 1, 5, 1080, {}, 0, 0, 0, 0, 0, 0};
    ito_lt_identity identity{};
    ito_lt_snapshot snapshot{};
    ito_lt_file file{};
    ito_lt_request request{};
    auto buffer = transfer();
    uint32_t length = 17;
    for (unsigned i = 0; i < 2; ++i) {
        verify(ito_lt_torrent_tracker_route(owner, 4, 50000, 50000, 3) == ITO_LT_FAILED
               && ito_lt_torrent_tracker_route(owner, 0, 0, 0, 0) == ITO_LT_OK
               && ito_lt_torrent_inspect_route(owner, &route) == ITO_LT_OK
               && !route.transport.connections && !route.transport.download
               && !route.transport.upload && !route.protocols && !route.candidates
               && !route.http && !route.udp, "invalid retirement receipt");
        verify(load(owner, metadata()) == ITO_LT_FAILED
               && ito_lt_torrent_tracker_identity(owner, &identity) == ITO_LT_FAILED
               && ito_lt_torrent_inspect(owner, &snapshot, &file, 1) == ITO_LT_FAILED
               && ito_lt_torrent_poll(owner, &request, buffer.data(), contract::abi_length(buffer.size())) == ITO_LT_FAILED
               && ito_lt_torrent_piece(owner, 0, buffer.data(), 3) == ITO_LT_FAILED
               && ito_lt_torrent_request_read(owner, 1, 0, 0, 0, 10) == ITO_LT_FAILED
               && ito_lt_torrent_poll_read(owner, 1, nullptr, 0, &length) == ITO_LT_FAILED
               && length == 17 && ito_lt_torrent_set_upload(owner, 1) == ITO_LT_FAILED
               && ito_lt_torrent_start(owner) == ITO_LT_FAILED,
               "retired owner accepted payload work");
    }
    verify(ito_lt_torrent_close(owner) == ITO_LT_OK
           && ito_lt_torrent_inspect_route(owner, &route) == ITO_LT_STALE
           && ito_lt_torrent_close(owner) == ITO_LT_STALE, "leaked retired generation");
}

inline void an_unprovable_withdrawal_retires_the_session()
{
    using namespace ito::native::torrent;
    ito::native::ManagedDisk disk;
    auto peers = PeerTransport::tracked();
    std::optional<lt::session> backend(std::in_place, peers.settings(disk, 128));
    struct Cancel {
        ito::native::ManagedDisk& disk;
        ~Cancel() { disk.cancel(); }
    } cancel{disk};
    peers.activate(*backend);
    Transport transport;
    transport.register_identity(*backend);
    Transport::initialize(*backend);
    Source source;
    auto const bytes = metadata();
    verify(source.add(*backend, peers, disk, false, reinterpret_cast<uint8_t const*>(bytes.data()),
                      static_cast<uint32_t>(bytes.size())) == ITO_LT_OK, "withdrawal fixture");
    auto const handle = source.handle();
    verify(transport.configure(*backend, handle, {4, 65536, 8192}) == ITO_LT_OK,
           "failed tracker setup");
    transport.protocols(1);
    handle.flush_cache();
    ito_lt_request outstanding{};
    Block scratch{};
    auto const deadline = std::chrono::steady_clock::now() + std::chrono::seconds(5);
    while (!outstanding.ticket && std::chrono::steady_clock::now() < deadline) {
        verify(disk.poll(outstanding, scratch.data()) == ITO_LT_OK, "flush poll");
        std::this_thread::yield();
    }
    verify(outstanding.ticket && outstanding.kind == ITO_LT_FLUSH, "missing in-flight work");

    // The closed session filter is not a proof if this torrent opts out.
    // Reassigning the session settings cannot repair that torrent flag.
    handle.unset_flags(lt::torrent_flags::apply_ip_filter);
    verify(!(handle.status({}).flags & lt::torrent_flags::apply_ip_filter), "missing drift");
    verify(transport.configure(*backend, handle, {}) == ITO_LT_FAILED,
           "acknowledged an unverified close");
    transport.withdraw_or_retire(backend, disk, peers, handle);
    verify(!backend && !handle.is_valid(), "live backend after failed withdrawal");
    verify(disk.complete(outstanding.ticket, 1, nullptr, 0) == ITO_LT_STALE
           && disk.poll(outstanding, scratch.data()) == ITO_LT_STALE,
           "retired disk still accepts host work");
}
}
