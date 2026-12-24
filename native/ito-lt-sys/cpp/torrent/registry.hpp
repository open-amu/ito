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
}
