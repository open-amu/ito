// Only the session thread observes peers. The owner must recheck the
// active limit before copying a complete sample across the ABI.
#pragma once

#include "../session/endpoint.hpp"
#include <libtorrent/peer_info.hpp>
#include <cstring>

namespace ito::native::torrent {
class ConnectedPeers {
    ito_lt_connected_peers page{};
    bool overflow = false;

public:
    template<class Peer>
    void record(Peer const& peer, lt::peer_info const& info)
    {
        if (peer.is_disconnecting()) return;
        if (page.count == ITO_LT_MAX_CONNECTED_PEERS) {
            // The extra peer might be gone by the route check. Its
            // disappearance cannot make this partial sample complete.
            overflow = true;
            return;
        }
        auto& row = page.rows[page.count++];
        row.address = network::encode(info.ip.address(), info.ip.port());
        row.progress_ppm = static_cast<uint32_t>(info.progress_ppm);
        row.download_bytes_per_second = static_cast<uint32_t>(info.payload_down_speed);
        row.upload_bytes_per_second = static_cast<uint32_t>(info.payload_up_speed);
        // Never truncate a remote string into a different client name.
        if (!info.client.empty() && info.client.size() <= sizeof(row.client)) {
            row.client_size = static_cast<uint32_t>(info.client.size());
            std::memcpy(row.client, info.client.data(), info.client.size());
        }
    }

    uint32_t publish(ito_lt_connected_peers& out, uint32_t limit) const
    {
        if (overflow || page.count > limit) return ITO_LT_BUSY;
        out = page;
        return ITO_LT_OK;
    }
};
}
