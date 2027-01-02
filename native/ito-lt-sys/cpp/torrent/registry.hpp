// Every torrent entry point uses one slot table. Registry ownership covers
// physical readback and withdrawal even when a failed owner rejects payload.
#pragma once

#include "owner.hpp"
#include "../session/process.hpp"

namespace ito::native::torrent {
inline auto& torrents()
{
    return process_slots<Owner, SessionKind::torrent>();
}
}
