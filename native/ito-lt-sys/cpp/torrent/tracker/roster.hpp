// Authorize exact public endpoints. The native filter is a second gate,
// independent of the host checks. Origin never comes from the peer itself.
#pragma once

#include "ingress.hpp"
#include <libtorrent/session.hpp>
#include <set>
#include <vector>

namespace ito::native::torrent::tracker {
constexpr uint32_t batch_limit = 128;
constexpr uint32_t maximum = ITO_LT_SESSION_CONNECTIONS > batch_limit
    ? ITO_LT_SESSION_CONNECTIONS : batch_limit;

constexpr bool valid_origin(uint32_t source)
{
    return source && source <= 32 && !(source & (source - 1));
}

bool eligible(ito_lt_endpoint const& peer);
bool eligible_from(uint32_t source, ito_lt_endpoint const& peer);
class Pex;

class Roster {
    using Endpoint = lt::tcp::endpoint;
    struct Entry {
        Endpoint peer;
        uint32_t sources;
        // A connected peer can outlive its last retry source.
        uint32_t connected = 0;
        uint32_t origin() const;
    };
    ito_lt_listener listener_{};
    bool outbound_ipv6_ = false;
    // One grant can retain several pages. Withdrawal clears even dormant
    // retries. A repeat offer cannot move an entry ahead of older peers.
    std::vector<Entry> entries_;
    lt::ip_filter addresses() const;
    lt::port_filter ports() const;
    template <class Change>
    uint32_t rotate(lt::session&, lt::torrent_handle const&, Pex&, Change);

public:
    bool empty() const { return entries_.empty() && !listener_.port; }
    void clear() { entries_.clear(); listener_ = {}; outbound_ipv6_ = false; }
    void listen(ito_lt_listener grant) { listener_ = grant; }
    ito_lt_listener listener() const { return listener_; }
    void outbound_ipv6(bool granted) { outbound_ipv6_ = granted; }
    bool outbound_ipv6() const { return outbound_ipv6_; }
    PeerFamilies families() const { return PeerFamilies::granted(listener_, outbound_ipv6_); }
    uint32_t origin(Endpoint const& endpoint) const;
    uint32_t append(uint32_t source, ito_lt_endpoint const* peers, uint32_t count,
                    std::set<Endpoint> const& live = {});
    uint32_t update(lt::session& backend, lt::torrent_handle const& handle, Pex& pex,
                    uint32_t source, ito_lt_endpoint const* peers, uint32_t count);
    uint32_t discard_candidates(lt::session& backend, lt::torrent_handle const& handle, Pex& pex,
                                uint32_t source);
    void install(lt::session& backend) const;
    void connect(lt::torrent_handle const& handle) const;
    void inspect(lt::session& backend, lt::torrent_handle const& handle,
                 ito_lt_route& readback, uint16_t proxy_port = 0) const;
};
}
