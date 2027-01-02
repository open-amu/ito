// Snapshot live connections, retire exact retries and replace both filters
// on one network turn. A retry must not start between the snapshot and erase.
#include "roster.hpp"
#include "pex.hpp"
#include <libtorrent/aux_/session_impl.hpp>
#include <libtorrent/peer_connection.hpp>
#include <libtorrent/torrent.hpp>
#include <algorithm>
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
    // A live peer is already ineligible for the candidate cache. Treat
    // it as having no retry port on disconnect. A later explicit offer
    // can restore connectability through the normal add_peer path.
    if ((*found)->connection) {
        (*found)->connectable = false;
        return true;
    }
    auto changes = get_peer_list_state();
    m_peer_list->erase_peer(found, &changes);
    // No iterator or reference to the removed entry may be used again.
    peers_erased(changes.erased);
    update_want_peers();
    return true;
}
}

namespace ito::native::torrent::tracker {
template <class Change>
uint32_t Roster::rotate(lt::session& backend, lt::torrent_handle const& handle, Pex& pex,
                        Change change)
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
        auto& next = replacement.entries_;
        auto const retired = [&](auto const& entry) {
            return !entry.sources && !live.count(entry.peer);
        };
        next.erase(std::remove_if(next.begin(), next.end(), retired), next.end());
        auto const result = change(replacement, live);
        if (result != ITO_LT_OK) return result;

        // An address and port can each remain authorized by other entries.
        // Updating the two filters alone would leave their old pair dialable.
        for (auto const& entry : entries_) {
            auto const retry = [&](auto const& row) {
                return row.peer == entry.peer && row.sources;
            };
            if (std::none_of(next.begin(), next.end(), retry) && !torrent->ito_forget_peer(entry.peer))
                return ITO_LT_FAILED;
        }
        session->set_ip_filter(std::make_shared<lt::ip_filter>(replacement.addresses()));
        session->set_port_filter(replacement.ports());
        std::vector<Endpoint> public_peers;
        for (auto const& entry : replacement.entries_)
            if (entry.origin() != 32) public_peers.push_back(entry.peer);
        pex.replace(public_peers);
        *this = std::move(replacement);
        return ITO_LT_OK;
    });
    auto result = rotate.get_future();
    lt::post(backend.get_context(), [task = std::move(rotate)]() mutable { task(); });
    return result.get();
}

uint32_t Roster::update(lt::session& backend, lt::torrent_handle const& handle, Pex& pex,
                        uint32_t source, ito_lt_endpoint const* peers, uint32_t count)
{
    return rotate(backend, handle, pex, [&](Roster& next, auto const& live) {
        return next.append(source, peers, count, live);
    });
}

uint32_t Roster::discard_candidates(lt::session& backend, lt::torrent_handle const& handle,
                                    Pex& pex, uint32_t source)
{
    if (!valid_origin(source)) return ITO_LT_INVALID;
    if (entries_.empty()) return ITO_LT_OK;
    return rotate(backend, handle, pex, [&](Roster& next, auto const& live) {
        auto& entries = next.entries_;
        for (auto& entry : entries) {
            if (entry.sources == source) entry.connected = source;
            entry.sources &= ~source;
        }
        auto const discard = [&](Entry const& entry) {
            return !entry.sources && !live.count(entry.peer);
        };
        entries.erase(std::remove_if(entries.begin(), entries.end(), discard), entries.end());
        return ITO_LT_OK;
    });
}
}
