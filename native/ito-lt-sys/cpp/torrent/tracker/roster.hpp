// Authorize exact public endpoints. The native filter is a second gate,
// independent of the host checks. Origin never comes from the peer itself.
#pragma once

#include "ito_lt.h"
#include <libtorrent/session.hpp>
#include <map>

namespace ito::native::torrent::tracker {
constexpr uint32_t maximum = 128;

bool eligible(ito_lt_endpoint peer);

class Roster {
    std::map<lt::tcp::endpoint, uint32_t> entries_;
    lt::ip_filter addresses() const;
    lt::port_filter ports() const;

public:
    bool empty() const { return entries_.empty(); }
    void clear() { entries_.clear(); }
    uint32_t append(uint32_t origin, ito_lt_endpoint const* peers, uint32_t count);
    void install(lt::session& backend) const;
    void connect(lt::torrent_handle const& handle) const;
    void inspect(lt::session& backend, lt::torrent_handle const& handle,
                 ito_lt_route& readback, uint16_t proxy_port = 0) const;
};
}
