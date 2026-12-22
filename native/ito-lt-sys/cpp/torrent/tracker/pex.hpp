// A PEX grant lasts for one roster. The network thread may queue
// suggestions, but has no API here to authorize or initiate connections.
#pragma once

#include "ito_pex.h"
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

    void configure(bool enabled);
    void revoke() noexcept;
    void allow(ito_lt_endpoint const* peers, uint32_t count);
    bool enabled() const;
    bool authorized(Endpoint const& peer) const;
    Ticket ticket(Endpoint const& peer) const;
    bool receive(Ticket const& grant, Endpoint const& from, lt::span<char const> frame,
                 Clock::time_point now);
    bool poll(ito_pex_page& output);

private:
    mutable std::mutex mutex_;
    Ticket active_;
    std::map<Endpoint, Clock::time_point> sources_;
    ito_pex_page pending_{};
};
}
