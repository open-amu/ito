// Never let a remote replace the approved retry port. Public transfers can
// negotiate receive-only BEP 11. Nothing publishes our roster to a peer.
#pragma once

#include "pex.hpp"
#include <libtorrent/extensions.hpp>
#include <libtorrent/peer_connection.hpp>
#include <libtorrent/peer_connection_handle.hpp>

namespace ito::native::torrent::tracker {
class Handshake final : public lt::torrent_plugin {
    static constexpr lt::string_view name = "ito_handshake";
    std::shared_ptr<Pex> pex_;
    class Peer final : public lt::peer_plugin {
        lt::peer_connection_handle peer_;
        std::shared_ptr<Pex> pex_;
        Pex::Ticket ticket_;
        bool negotiated_ = false;

        bool authorized() const
        {
            return ticket_ && pex_->ticket(peer_.remote()) == ticket_;
        }

    public:
        Peer(lt::peer_connection_handle peer, std::shared_ptr<Pex> pex)
            : peer_(std::move(peer)), pex_(std::move(pex))
        {
            if (pex_ && peer_.is_outgoing()) ticket_ = pex_->ticket(peer_.remote());
        }

        lt::string_view type() const override { return name; }

        bool supplies_pex() const
        {
            return negotiated_ && !peer_.is_disconnecting() && authorized();
        }

        void add_handshake(lt::entry& data) override
        {
            if (authorized()) data["m"]["ut_pex"] = Pex::message;
        }

        bool on_extension_handshake(lt::bdecode_node const& data) override
        {
            auto const port = data.dict_find_int_value("p");
            // BEP 10 p is a listener, unrelated to an inbound source port.
            // The pinned protocol never installs it as a retry endpoint.
            if (peer_.is_outgoing() && port && port != peer_.remote().port()) {
                peer_.disconnect(lt::errors::invalid_message, lt::operation_t::bittorrent);
                return true;
            }
            auto const extensions = data.dict_find_dict("m");
            auto const id = extensions ? extensions.dict_find_int_value("ut_pex") : 0;
            negotiated_ = ticket_ && id > 0 && id <= UINT8_MAX;
            // Keep the port guard even when the other side disables PEX.
            return true;
        }

        bool on_extended(int length, int message, lt::span<char const> body) override
        {
            if (message != Pex::message) return false;
            if (length < 1 || length > Pex::bytes) {
                peer_.disconnect(lt::errors::invalid_pex_message, lt::operation_t::bittorrent);
                return true;
            }
            if (negotiated_ && body.size() == length && !peer_.is_disconnecting())
                pex_->receive(ticket_, peer_.remote(), body, Pex::Clock::now());
            return true;
        }
    };
public:
    explicit Handshake(std::shared_ptr<Pex> pex) : pex_(std::move(pex)) {}

    // Session thread only. A reconnect to the same endpoint has its own
    // negotiation and a replaced grant cannot validate an old connection.
    static bool supplies_pex(lt::peer_connection& connection)
    {
        auto const* peer = dynamic_cast<Peer const*>(connection.find_plugin(name));
        return peer && peer->supplies_pex();
    }

    std::shared_ptr<lt::peer_plugin> new_connection(lt::peer_connection_handle const& peer) override
    {
        return std::make_shared<Peer>(peer, pex_);
    }
};
}
