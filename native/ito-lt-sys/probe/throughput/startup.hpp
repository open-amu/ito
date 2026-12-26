// libtorrent 2.0.16 gives a rate limited channel no credit until a request
// has waited for a tick, which takes up to half a second. The managed session
// offers one allowance before it connects. Every other limited receiver needs
// the same, or a short transfer times the limiter instead of the payload.
#pragma once

#include "limits.hpp"

namespace throughput {
// Call once, after adding the torrent and before its first connection. An
// unlimited direction needs no credit. Throws if a balance already exists.
void offer_start(lt::session& session, lt::torrent_handle const& handle, Limits rates);

int startup_check();
}
