// Bound a normal synchronized burst and check live credits again before
// the picker sees each block. Reconnected peers may overlap previous I/O.
#pragma once

#include "../disk/budget.hpp"
#include <libtorrent/extensions.hpp>
#include <libtorrent/peer_connection_handle.hpp>
#include <libtorrent/settings_pack.hpp>
#include <cstdint>
#include <memory>

namespace ito::native::torrent {
struct ReceiveLimits {
    using sp = lt::settings_pack;
    static constexpr int connections = ITO_LT_SESSION_CONNECTIONS;
    static_assert(connections > 0);
    static constexpr int bytes = 512 * 1024;
    // Include partial blocks at both ends. Bitfields for the maximum
    // piece count must still fit in a single protocol message.
    static constexpr auto burst = std::uint64_t{connections} * (bytes / ITO_LT_BLOCK + 2);
    static_assert(bytes > ITO_LT_MAX_PIECES / 8 + 5);
    static_assert(burst <= disk::JobBudget::writes && burst <= disk::JobBudget::hashes);

    static void apply(sp& settings)
    {
        settings.set_int(sp::connections_limit, connections);
        settings.set_int(sp::connections_slack, 0);
        settings.set_int(sp::max_peer_recv_buffer_size, bytes);
    }

    static bool matches(sp const& settings)
    {
        return settings.get_int(sp::connections_limit) == connections
            && settings.get_int(sp::connections_slack) == 0
            && settings.get_int(sp::max_peer_recv_buffer_size) == bytes;
    }
};

class ReceiveGate final : public lt::torrent_plugin {
    using Budget = std::shared_ptr<disk::JobBudget const>;
    Budget budget_;

    class Peer final : public lt::peer_plugin {
        Budget budget_;
        lt::peer_connection_handle peer_;
    public:
        Peer(Budget budget, lt::peer_connection_handle peer)
            : budget_(std::move(budget)), peer_(std::move(peer)) {}

        bool on_piece(lt::peer_request const&, lt::span<char const>) override
        {
            // In 2.0.16 this hook and the following async_write + optional
            // hash run in the same network turn. Refuse BEFORE marking a
            // block as writing. Disconnect returns requests to the picker
            // without a disk error, failed hash or compensating clear.
            if (budget_->can_receive()) return false;
            peer_.disconnect(lt::errors::no_memory, lt::operation_t::file_write);
            return true;
        }
    };

public:
    explicit ReceiveGate(Budget budget) : budget_(std::move(budget)) {}

    std::shared_ptr<lt::peer_plugin> new_connection(lt::peer_connection_handle const& peer) override
    {
        return std::make_shared<Peer>(budget_, peer);
    }
};
}
