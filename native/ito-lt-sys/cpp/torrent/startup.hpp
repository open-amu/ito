// Only the first transfer grant can advance the bandwidth clock. A
// second grant, reconnect or pause does not create another allowance.
#pragma once

#include "ito_lt.h"
#include <libtorrent/session.hpp>

namespace ito::native::torrent {
class StartupQuota {
    bool used_ = false;

public:
    // A loopback swarm gets exactly one torrent, with fixed limits.
    static void swarm(lt::session& backend, lt::torrent_handle const& handle, int down, int up);

    // Managed rates belong to the global peer class. Closure is reversible,
    // but the one startup opportunity belongs to the whole native session.
    void configure(lt::session& backend, ito_lt_transport previous, ito_lt_transport next);
};
}
