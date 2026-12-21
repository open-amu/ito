// Admission precedes every connection, including reconnects. No peer
// may turn picker possession into an upload or enqueue a payload disk read.
#pragma once

#include <libtorrent/extensions.hpp>
#include <memory>

namespace ito::native::torrent {
class DownloadOnly final : public lt::torrent_plugin {
    struct Peer final : lt::peer_plugin {
        // Decline interest before unchoking. Consume requests independently
        // since the fast extension can request pieces while still choked.
        bool on_interested() override { return true; }
        bool on_request(lt::peer_request const&) override { return true; }
    };

public:
    std::shared_ptr<lt::peer_plugin> new_connection(lt::peer_connection_handle const&) override
    {
        return std::make_shared<Peer>();
    }
};
}
