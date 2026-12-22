// Snapshot live connections, retire exact retries and replace both filters
// on one network turn. A retry must not start between the snapshot and erase.
#include "roster.hpp"
#include "pex.hpp"
#include <libtorrent/aux_/session_impl.hpp>
#include <libtorrent/peer_connection.hpp>
#include <libtorrent/torrent.hpp>
#include <future>

namespace libtorrent {
// Declared in the audited torrent header overlay. Use the same peer list,
// candidate-cache and picker cleanup as torrent::port_filter_updated.
bool torrent::ito_forget_peer(tcp::endpoint const& peer)
{
    TORRENT_ASSERT(is_single_thread());
    if (!m_peer_list) return true;
    auto const [first, last] = m_peer_list->find_peers(peer.address());
    auto const found = std::find_if(first, last, [&](auto const* p) { return p->port == peer.port(); });
    if (found == last) return true;
    if ((*found)->connection) return false;
    auto changes = get_peer_list_state();
    m_peer_list->erase_peer(found, &changes);
    // No iterator or reference to the removed entry may be used again.
    peers_erased(changes.erased);
    update_want_peers();
    return true;
}
}

namespace ito::native::torrent::tracker {
uint32_t Roster::update(lt::session& backend, lt::torrent_handle const& handle, Pex& pex,
                        uint32_t source, ito_lt_endpoint const* peers, uint32_t count)
{
    std::packaged_task<uint32_t()> rotate([&, session = backend.native_handle()]() -> uint32_t {
        auto const torrent = handle.native_handle();
        if (!session || !torrent || session->num_torrents() != 1) return ITO_LT_FAILED;
        std::set<Endpoint> live;
        for (auto const& connection : session->ito_connections()) live.insert(connection->remote());
        // Pending handshakes may exist only in the session. Conversely,
        // never erase a peer while the picker still owns its connection.
        for (auto const& entry : entries_) {
            auto const range = torrent->find_peers(entry.peer.address());
            if (std::any_of(range.first, range.second, [&](auto const* peer) {
                    return peer->port == entry.peer.port() && peer->connection;
                })) live.insert(entry.peer);
        }
        auto replacement = *this;
        auto const result = replacement.append(source, peers, count, live);
        if (result != ITO_LT_OK) return result;

        // An address and port can each remain authorized by other entries.
        // Updating the two filters alone would leave their old pair dialable.
        for (auto const& entry : entries_) {
            if (!replacement.origin(entry.peer) && !torrent->ito_forget_peer(entry.peer))
                return ITO_LT_FAILED;
        }
        session->set_ip_filter(std::make_shared<lt::ip_filter>(replacement.addresses()));
        session->set_port_filter(replacement.ports());
        std::vector<Endpoint> public_peers;
        for (auto const& entry : replacement.entries_)
            if (entry.origin != 32) public_peers.push_back(entry.peer);
        pex.replace(public_peers);
        *this = std::move(replacement);
        return ITO_LT_OK;
    });
    auto result = rotate.get_future();
    lt::post(backend.get_context(), [task = std::move(rotate)]() mutable { task(); });
    return result.get();
}
}
