// The network thread checks the disk before each protocol message, even
// when one socket read includes many short v2 file tails.
#pragma once

#include "../disk/budget.hpp"
#include "../disk/pressure.hpp"
#include <libtorrent/extensions.hpp>
#include <libtorrent/peer_connection_handle.hpp>
#include <libtorrent/platform_util.hpp>
#include <libtorrent/settings_pack.hpp>
#include <algorithm>
#include <cstdint>
#include <memory>

namespace ito::native::torrent {
struct ReceiveLimits {
    using sp = lt::settings_pack;
    static constexpr int connections = ITO_LT_SESSION_CONNECTIONS;
    static_assert(connections > 0);
    static constexpr int bytes = 512 * 1024;
    // A message can admit one write and its hash at watermark - 1.
    // A draining callback still holds its own credit across a wake.
    static constexpr auto burst = disk::DownloadPressure::watermark + 2;
    static_assert(bytes > ITO_LT_MAX_PIECES / 8 + 5);
    static_assert(burst <= disk::JobBudget::writes && burst <= disk::JobBudget::hashes);

    static int startup_connections()
    {
        // Libtorrent 2.0.16 caps startup connections in session_impl
        // before any route can open. Its handle count is at most 10^7.
        int const startup = std::max(5, (lt::max_open_files() - 20) * 8 / 10);
        return std::min(connections, startup);
    }

    static void apply(sp& settings, int count = startup_connections())
    {
        settings.set_int(sp::connections_limit, count);
        settings.set_int(sp::connections_slack, 0);
        settings.set_int(sp::max_peer_recv_buffer_size, bytes);
    }

    static bool matches(sp const& settings)
    {
        return settings.get_int(sp::connections_limit) == startup_connections()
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
