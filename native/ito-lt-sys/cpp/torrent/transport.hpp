// One transport envelope for an endpoint-free torrent. Never infer
// installed settings from a previous successful assignment.
#pragma once

#include "ito_lt.h"
#include <libtorrent/session.hpp>

namespace ito::native::torrent {

class Transport {
    ito_lt_transport approved_{};

    static ito_lt_transport read(lt::session& backend, lt::torrent_handle const& handle,
                                 bool opening = false);

public:
    static bool valid(ito_lt_transport request);
    static void initialize(lt::session& backend);
    void withdraw(lt::session& backend) noexcept;
    uint32_t configure(lt::session& backend, lt::torrent_handle const& handle,
                       ito_lt_transport request) noexcept;
    uint32_t inspect(lt::session& backend, lt::torrent_handle const& handle,
                     ito_lt_transport& actual) const noexcept;
};
}
