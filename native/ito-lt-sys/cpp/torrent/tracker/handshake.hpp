// In 2.0.16 a peer may replace its retry port through the extended
// handshake. No advertised endpoint can enlarge a tracker authorization.
#pragma once

#include <libtorrent/extensions.hpp>
#include <libtorrent/peer_connection_handle.hpp>

namespace ito::native::torrent::tracker {
class Handshake final : public lt::torrent_plugin {
    class Peer final : public lt::peer_plugin {
        lt::peer_connection_handle peer_;
    public:
        explicit Peer(lt::peer_connection_handle peer) : peer_(std::move(peer)) {}
        bool on_extension_handshake(lt::bdecode_node const& data) override
        {
            auto const port = data.dict_find_int_value("p");
            if (port && port != peer_.remote().port())
                peer_.disconnect(lt::errors::invalid_message, lt::operation_t::bittorrent);
            return true;
        }
    };
public:
    std::shared_ptr<lt::peer_plugin> new_connection(lt::peer_connection_handle const& peer) override
    {
        return std::make_shared<Peer>(peer);
    }
};

inline std::shared_ptr<lt::torrent_plugin> handshake(lt::torrent_handle const&, lt::client_data_t)
{
    return std::make_shared<Handshake>();
}
}
