// Every torrent entry point uses one slot table. Registry ownership covers
// physical readback and withdrawal even when a failed owner rejects payload.
#pragma once

#include "owner.hpp"
#include "../session/slots.hpp"

namespace ito::native::torrent {
inline auto& torrents()
{
    static Slots<Owner, SessionKind::torrent> registry;
    return registry;
}

enum class Entry {
    load, magnet, inspect, paused, capture, select, pause, start, reset, piece,
    restart_ready, set_upload, configure_transport, connect_peers, poll_pex,
    collect, request_read, cancel_read, poll_read, have, disk_stats, post_stats,
    poll, complete, inspect_route, inspect_transport, tracker_identity, swarm
};

bool preserves_readback(Entry entry);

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
