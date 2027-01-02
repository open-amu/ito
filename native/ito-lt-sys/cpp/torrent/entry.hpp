// All owner calls classify their effect on playback before validation.
// Even a rejected mutation must retire the previous readback.
#pragma once

#include "registry.hpp"

namespace ito::native::torrent {
enum class Entry {
    load, magnet, inspect, paused, capture, select, prefer, inspect_preferences, pause, start, reset, piece,
    restart_ready, set_upload, configure_transport, connect_peers, discard_candidates, poll_pex,
    collect, request_read, cancel_read, poll_read, have, disk_stats, post_stats,
    poll, complete, inspect_route, inspect_transport, tracker_identity, swarm, connected_peers
};

// Only these operations leave the last playback decision intact. Piece
// deadlines affect the picker, never the file priorities we read back.
// wait_disk shares only the exchange and cannot enter the owner.
inline bool preserves_readback(Entry entry)
{
    switch (entry) {
    case Entry::collect: case Entry::request_read: case Entry::cancel_read:
    case Entry::poll_read: case Entry::have: case Entry::disk_stats: case Entry::post_stats:
    case Entry::poll: case Entry::complete:
    case Entry::inspect_preferences:
    case Entry::inspect_route: case Entry::inspect_transport:
    case Entry::tracker_identity: case Entry::swarm: case Entry::connected_peers:
        return true;
    case Entry::load: case Entry::magnet: case Entry::inspect:
    case Entry::paused: case Entry::capture: case Entry::select: case Entry::prefer:
    case Entry::pause: case Entry::start: case Entry::reset: case Entry::piece:
    case Entry::restart_ready: case Entry::set_upload:
    case Entry::configure_transport: case Entry::connect_peers: case Entry::discard_candidates:
    case Entry::poll_pex:
        return false;
    }
    return false;
}

template <class Operation>
uint32_t call(uint64_t session, Entry entry, Operation operation, bool valid = true) noexcept
try {
    auto const result = torrents().call(session, [&](Owner& owner) -> uint32_t {
        if (!preserves_readback(entry)) owner.invalidate_readback();
        if (!valid) return ITO_LT_INVALID;
        // A failed session must still accept withdrawal and physical inspection.
        if (entry == Entry::configure_transport || entry == Entry::inspect_transport
            || entry == Entry::inspect_route) return operation(owner);
        return owner.call(operation);
    });
    // Invalid wire input must still report INVALID for retired handles.
    return valid ? result : uint32_t(ITO_LT_INVALID);
} catch (...) {
    return ITO_LT_FAILED;
}
}
