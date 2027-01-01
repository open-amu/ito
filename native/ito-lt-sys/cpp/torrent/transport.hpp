// One audited route and roster per torrent. Never infer
// installed settings from a previous successful assignment.
#pragma once

#include "tracker/roster.hpp"
#include "tracker/pex.hpp"
#include "peer_transport.hpp"
#include "startup.hpp"
#include <optional>
#include <libtorrent/session.hpp>

namespace ito::native::torrent {

class Transport {
    ito_lt_transport approved_{};
    StartupQuota quota_;

    tracker::Roster roster_;
    std::shared_ptr<tracker::Pex> pex_ = std::make_shared<tracker::Pex>();
    std::string fingerprint_;
    uint32_t key_ = 0;
    uint32_t protocols_ = 0;
    uint16_t proxy_port_ = 0;

    ito_lt_transport read(lt::session& backend, lt::torrent_handle const& handle,
                                 bool opening = false, ito_lt_route* result = nullptr) const;

public:
    void register_identity(lt::session& backend);
    tracker::PeerFamilies pex_families() const
    {
        return protocols_ & 16 ? roster_.families() : tracker::PeerFamilies{};
    }
    uint32_t protocols() const { return protocols_; }
    void protocols(uint32_t value)
    {
        // A family cannot authorize identity, peer admission or payload.
        roster_.outbound_ipv6((value & ITO_LT_OUTBOUND_IPV6) != 0);
        protocols_ = value & ~uint32_t(ITO_LT_OUTBOUND_IPV6);
        pex_->configure(pex_families());
    }
    std::shared_ptr<tracker::Pex> const& pex() const { return pex_; }
    tracker::Roster& roster() { return roster_; }
    bool observe(lt::session& backend, lt::torrent_handle const& handle, ito_lt_route& result) const;
    bool identify(lt::session& backend, ito_lt_identity& actual) const;
    // Sample the managed channel ceilings without walking the peer roster.
    ito_lt_transport physical(lt::session& backend) const;
    static constexpr bool valid_rate(uint32_t rate)
    {
        // Immediate grants require a second of reserve after charging the block.
        static_assert(ITO_LT_SESSION_RATE == INT32_MAX / 3 * 2);
        return rate > 0 && rate <= ITO_LT_SESSION_RATE;
    }
    static bool valid(ito_lt_transport request);
    static void initialize(lt::session& backend);
    void withdraw(lt::session& backend) noexcept;
    void withdraw_or_retire(std::optional<lt::session>& backend, ManagedDisk& disk,
                            PeerTransport& peers, lt::torrent_handle const& handle) noexcept;
    uint32_t configure(lt::session& backend, lt::torrent_handle const& handle,
                       ito_lt_transport request, uint16_t proxy = 0, ito_lt_listener listener = {},
                       bool* listener_submitted = nullptr) noexcept;
    uint32_t inspect(lt::session& backend, lt::torrent_handle const& handle,
                     ito_lt_transport& actual) const noexcept;
};
}
