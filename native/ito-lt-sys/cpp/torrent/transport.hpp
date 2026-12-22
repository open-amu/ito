// One audited route and roster per torrent. Never infer
// installed settings from a previous successful assignment.
#pragma once

#include "tracker/roster.hpp"
#include "peer_transport.hpp"
#include <optional>
#include <libtorrent/session.hpp>

namespace ito::native::torrent {

class Transport {
    ito_lt_transport approved_{};

    tracker::Roster roster_;
    std::string fingerprint_;
    uint32_t key_ = 0;
    uint32_t protocols_ = 0;

    ito_lt_transport read(lt::session& backend, lt::torrent_handle const& handle,
                                 bool opening = false, ito_lt_route* result = nullptr) const;

public:
    void register_identity(lt::session& backend);
    uint32_t protocols() const { return protocols_; }
    void protocols(uint32_t value) { protocols_ = value; }
    tracker::Roster& roster() { return roster_; }
    bool observe(lt::session& backend, lt::torrent_handle const& handle, ito_lt_route& result) const;
    bool identify(lt::session& backend, ito_lt_identity& actual) const;
    static bool valid(ito_lt_transport request);
    static void initialize(lt::session& backend);
    void withdraw(lt::session& backend) noexcept;
    void withdraw_or_retire(std::optional<lt::session>& backend, ManagedDisk& disk,
                            PeerTransport& peers, lt::torrent_handle const& handle) noexcept;
    uint32_t configure(lt::session& backend, lt::torrent_handle const& handle,
                       ito_lt_transport request) noexcept;
    uint32_t inspect(lt::session& backend, lt::torrent_handle const& handle,
                     ito_lt_transport& actual) const noexcept;
};
}
