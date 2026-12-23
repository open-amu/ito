// A PEX grant lasts for one roster. The network thread may queue
// suggestions, but has no API here to authorize or initiate connections.
#pragma once

#include "ito_pex.h"
#include "families.hpp"
#include <libtorrent/socket.hpp>
#include <libtorrent/span.hpp>
#include <chrono>
#include <map>
#include <memory>
#include <mutex>

namespace ito::native::torrent::tracker {
class Pex {
    struct Grant {};
public:
    using Ticket = std::shared_ptr<Grant const>;
    using Clock = std::chrono::steady_clock;
    using Endpoint = lt::tcp::endpoint;
    static constexpr int message = 87;
    static constexpr int bytes = 4096;
    static constexpr int changes = 50;

    void configure(bool enabled, ito_lt_listener listener = {});
    void revoke() noexcept;
    void replace(lt::span<Endpoint const> peers);
    bool enabled() const;
    bool authorized(Endpoint const& peer) const;
    Ticket ticket(Endpoint const& peer) const;
    bool receive(Ticket const& grant, Endpoint const& from, lt::span<char const> frame,
                 Clock::time_point now);
    bool poll(ito_pex_page& output);

private:
    mutable std::mutex mutex_;
    PeerFamilies families_{};
    std::map<Endpoint, Ticket> sources_;
    // At most one roster of endpoints may publish per minute. Keep
    // the cooldown even across eviction. Revocation clears both tables.
    std::map<Endpoint, Clock::time_point> cooldown_;
    ito_pex_page pending_{};
};
}
