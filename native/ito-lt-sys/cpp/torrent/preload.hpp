// Observe the pinned peer queue only from network callbacks. A request
// hook precedes validation, so it may disqualify a connection but never
// initiate a read. Only a subsequent payload send can expose a queued hint.
#pragma once

#include "../disk/interface.hpp"
#include <libtorrent/aux_/session_interface.hpp>
#include <libtorrent/extensions.hpp>
#include <libtorrent/peer_connection.hpp>
#include <libtorrent/peer_connection_handle.hpp>
#include <libtorrent/torrent.hpp>

namespace ito::native::torrent {
class Preload final : public lt::torrent_plugin {
    using Gate = std::shared_ptr<disk::Upload>;
    Gate gate_;

    class Peer final : public lt::peer_plugin {
        Gate gate_;
        lt::peer_connection_handle peer_;
        std::weak_ptr<disk::Upload::Grant const> grant_;
        std::weak_ptr<disk::Upload::Preview const> pending_;

        void withdraw()
        {
            if (!pending_.expired()) gate_->cancel_preview(pending_);
        }

    public:
        Peer(Gate gate, lt::peer_connection_handle peer, disk::Upload::Permission const& grant)
            : gate_(std::move(gate)), peer_(std::move(peer)), grant_(grant) {}

        bool on_request(lt::peer_request const& request) override
        {
            auto const grant = grant_.lock();
            if (!grant) return false;
            auto const connection = peer_.native_handle();
            auto const t = connection ? connection->associated_torrent().lock() : nullptr;
            // Never let a predictive request, partial seed or replacement
            // grant lend its queue to a later fully seeded session.
            if (!t || t->num_peers() != 1 || !t->is_seed() || t->seed_mode()
                || !t->user_have_piece(request.piece) || !grant->covers(request.piece)) {
                grant_.reset();
                withdraw();
            }
            return false;
        }

        void sent_payload(int bytes) override
        {
            if (bytes <= 0 || !pending_.expired()) return;
            auto const held = grant_.lock();
            if (!held) return;
            auto const pc = peer_.native_handle();
            if (!pc || pc->is_disconnecting() || pc->is_connecting() || pc->in_handshake()
                || pc->is_choked() || !pc->is_peer_interested()) return;
            auto const& queue = pc->upload_queue();
            if (queue.empty()) return;
            auto const t = pc->associated_torrent().lock();
            if (!t || t->is_aborted() || t->is_deleted() || t->is_paused() || !t->has_storage()
                || t->seed_mode() || !t->is_seed() || t->num_peers() != 1) return;
            // is_seed() can reflect the state enum. Without a picker
            // user_have_piece() checks the same have-all bit for every
            // valid index. With one, recheck each distinct run instead.
            auto previous = queue.front().piece;
            if (!t->user_have_piece(previous)) return;
            if (t->has_picker()) {
                for (auto const& request : queue) {
                    if (request.piece == previous) continue;
                    previous = request.piece;
                    if (!t->user_have_piece(previous)) return;
                }
            }

            // The session owns the disk for this turn. No disk pointer or
            // peer reference escapes to the worker or a posted callback.
            auto* disk = dynamic_cast<ito::native::disk::Interface*>(&t->session().disk_thread());
            if (disk) pending_ = disk->preload(t->storage(), held, queue);
        }

        bool on_cancel(lt::peer_request const&) override { withdraw(); return false; }
        bool on_not_interested() override { withdraw(); return false; }
        void sent_reject_request(lt::peer_request const&) override { withdraw(); }
        void sent_choke() override { withdraw(); }
        void on_disconnect(lt::error_code const&) override { withdraw(); }
    };

public:
    explicit Preload(Gate gate) : gate_(std::move(gate)) {}

    std::shared_ptr<lt::peer_plugin> new_connection(lt::peer_connection_handle const& peer) override
    {
        // Connections predating an upload grant cannot prove the origin
        // of their queued requests. They keep the ordinary demand path.
        auto const held = gate_->connected();
        if (!held) return {};
        return std::make_shared<Peer>(gate_, peer, held);
    }
};
}
