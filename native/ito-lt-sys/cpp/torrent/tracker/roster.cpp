// No socket can enter the count without matching its exact authorized
// pair and one approved origin. Audit queued connections on the I/O thread.
#include "roster.hpp"
#include "proxy.hpp"
#include "../../session/network.hpp"
#include "../../session/endpoint.hpp"
#include <libtorrent/aux_/session_impl.hpp>
#include <libtorrent/peer_connection.hpp>
#include <libtorrent/torrent.hpp>
#include <algorithm>
#include <bitset>
#include <future>

namespace ito::native::torrent::tracker {
bool eligible(ito_lt_endpoint const& peer)
{
    return network::canonical(peer) && network::public_endpoint(network::decode(peer), peer.port);
}

bool eligible_from(uint32_t source, ito_lt_endpoint const& peer)
{
    if (source == 32) return private_peer(peer);
    // The admitted UDP tracker transport produces IPv4 records only.
    if (source == 2 && peer.family != 4) return false;
    return eligible(peer);
}

uint32_t Roster::Entry::origin() const
{
    // Count the strongest current source once, even after a withdrawal.
    for (auto bit : {4u, 1u, 2u, 8u, 16u, 32u})
        if (sources & bit) return bit;
    return connected;
}

uint32_t Roster::origin(Endpoint const& endpoint) const
{
    for (auto const& entry : entries_)
        if (entry.peer == endpoint) return entry.origin();
    return 0;
}

uint32_t Roster::append(uint32_t source, ito_lt_endpoint const* peers, uint32_t count,
                        std::set<Endpoint> const& live)
{
    if (!peers || !count || count > maximum || !valid_origin(source))
        return ITO_LT_INVALID;
    auto const families = PeerFamilies::granted(listener_);
    std::set<Endpoint> batch;
    std::vector<Endpoint> incoming;
    for (uint32_t i = 0; i < count; ++i) {
        if (!eligible_from(source, peers[i])) return ITO_LT_INVALID;
        if (source == 32 && !local_peer(listener_, peers[i])) return ITO_LT_INVALID;
        Endpoint const peer(network::decode(peers[i]), uint16_t(peers[i].port));
        if (!families.allows(peer.address().is_v6())) return ITO_LT_INVALID;
        if (batch.insert(peer).second && !origin(peer)) incoming.push_back(peer);
    }

    // Prefer idle peers absent from this offer. A repeat buys one round
    // of preference only: it cannot pin a dead peer or reset its age.
    auto needed = incoming.size() + entries_.size();
    std::bitset<maximum> retired;
    for (bool reported : {false, true}) {
        for (std::size_t i = 0; needed > maximum && i < entries_.size(); ++i) {
            auto const& peer = entries_[i].peer;
            if (live.count(peer) || bool(batch.count(peer)) != reported) continue;
            retired.set(i);
            --needed;
        }
    }

    // Preserve admission order and every independent origin of a survivor.
    std::vector<Entry> retained;
    retained.reserve(std::min<std::size_t>(needed, maximum));
    for (std::size_t i = 0; i < entries_.size(); ++i) {
        if (retired.test(i)) continue;
        auto entry = entries_[i];
        if (batch.count(entry.peer)) entry.sources |= source;
        retained.push_back(entry);
    }
    if (retained.size() == maximum && incoming.size() == batch.size()) return ITO_LT_ROSTER_FULL;
    for (auto const& peer : incoming) {
        if (retained.size() == maximum) break;
        retained.push_back({peer, source});
    }
    entries_.swap(retained);
    return ITO_LT_OK;
}

lt::ip_filter Roster::addresses() const
{
    auto result = incoming_filter(listener_);
    for (auto const& entry : entries_)
        result.add_rule(entry.peer.address(), entry.peer.address(), 0);
    return result;
}

lt::port_filter Roster::ports() const
{
    lt::port_filter result;
    result.add_rule(0, UINT16_MAX, lt::port_filter::blocked);
    for (auto const& entry : entries_) result.add_rule(entry.peer.port(), entry.peer.port(), 0);
    return result;
}

void Roster::install(lt::session& backend) const
{
    backend.set_ip_filter(addresses());
    backend.set_port_filter(ports());
}

void Roster::connect(lt::torrent_handle const& handle) const
{
    // This is the only admission site. No tracker URL or opaque peer
    // exchange data reaches libtorrent. Never generate an address cross product.
    for (auto const& entry : entries_)
        if (entry.sources) handle.connect_peer(entry.peer, {}, {});
}

void Roster::inspect(lt::session& backend, lt::torrent_handle const& handle,
                     ito_lt_route& readback, uint16_t proxy_port) const
{
    if (backend.is_dht_running() || backend.ssl_listen_port()
        || backend.is_listening() != bool(listener_.port) || backend.listen_port() != listener_.port
        || backend.get_ip_filter().export_filter() != addresses().export_filter())
        throw std::runtime_error("unexpected session resources");
    auto const expected = ports();
    std::packaged_task<bool()> inspect([&, session = backend.native_handle()] {
        auto const torrent = handle.native_handle();
        if (!session || !torrent || session->num_torrents() != 1) return false;
        auto const& filter = session->get_port_filter();
        for (uint32_t port = 0; port <= UINT16_MAX; ++port)
            if (filter.access(uint16_t(port)) != expected.access(uint16_t(port))) return false;
        if (!binding(listener_).matches(*session)) return false;
        readback.listener = listener_;
        // A connected-only entry can remain until the next rotation.
        // Count it only while its original socket is still present.
        readback.candidates = static_cast<uint32_t>(std::count_if(entries_.begin(), entries_.end(),
            [](auto const& entry) { return entry.sources != 0; }));
        auto const families = PeerFamilies::granted(listener_);
        // Incoming connections exist before their first handshake names
        // a torrent. The single-torrent session is the accounting boundary.
        for (auto const& peer : session->ito_connections()) {
            bool const utp = lt::aux::socket_type_idx(peer->get_socket()) == lt::socket_type_t::utp;
            if (utp) {
                if (!(listener_.flags & 1)) return false;
            } else if (peer->is_outgoing()) {
                if (!proxy::matches(*peer, proxy_port)) return false;
            } else if (proxy_port || lt::aux::socket_type_idx(peer->get_socket()) != lt::socket_type_t::tcp)
                return false;
            auto const ip = peer->remote().address();
            if (!families.allows(ip.is_v6())) return false;
            if (ip.is_v6()) ++readback.ipv6;
            else if (!network::public_endpoint(ip.to_v4().to_uint(), 1024)) ++readback.local;
            if (!peer->is_outgoing()) {
                if (!listener_.port || session->get_ip_filter().access(ip) != 0) return false;
                ++readback.inbound;
                if (utp) ++readback.utp_in;
                continue;
            }
            if (utp) ++readback.utp_out;
            auto const entry = std::find_if(entries_.begin(), entries_.end(),
                [&](auto const& row) { return row.peer == peer->remote(); });
            if (entry == entries_.end()) return false;
            if (!entry->sources) ++readback.candidates;
            auto const source = entry->origin();
            if (source == 1) ++readback.http;
            else if (source == 2) ++readback.udp;
            else if (source == 4) ++readback.https;
            else if (source == 8) ++readback.dht;
            else if (source == 16) ++readback.pex;
            else if (source == 32) ++readback.multicast;
            else return false;
        }
        auto const total = readback.http + readback.udp + readback.https + readback.dht + readback.pex
            + readback.multicast + readback.inbound;
        return total <= readback.transport.connections && total == uint32_t(session->num_connections());
    });
    auto result = inspect.get_future();
    lt::post(backend.get_context(), [task = std::move(inspect)]() mutable { task(); });
    if (!result.get()) throw std::runtime_error("unverified tracker routes");
}
}
