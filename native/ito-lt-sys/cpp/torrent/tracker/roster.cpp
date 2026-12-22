// No socket can enter the count without matching its exact authorized
// pair and one approved origin. Audit queued connections on the I/O thread.
#include "roster.hpp"
#include "proxy.hpp"
#include "../../session/network.hpp"
#include "../../session/public.hpp"
#include <libtorrent/aux_/session_impl.hpp>
#include <libtorrent/peer_connection.hpp>
#include <libtorrent/torrent.hpp>
#include <future>

namespace ito::native::torrent::tracker {
bool eligible(ito_lt_endpoint peer)
{
    return network::public_endpoint(peer.address, peer.port);
}

uint32_t Roster::append(uint32_t origin, ito_lt_endpoint const* peers, uint32_t count)
{
    // Repeated announcements from either authorized source charge one slot.
    // A policy change always drops the entire roster before reassigning it.
    if (!peers || !count || count > maximum || (!origin || origin > 32 || (origin & (origin - 1)))) return ITO_LT_INVALID;
    auto replacement = entries_;
    for (uint32_t i = 0; i < count; ++i) {
        if (origin == 32 ? !local_peer(listener_, peers[i]) : !eligible(peers[i])) return ITO_LT_INVALID;
        lt::tcp::endpoint const address(lt::address_v4(peers[i].address), uint16_t(peers[i].port));
        // The policy replaces all candidates when narrowed. Within a
        // grant prefer HTTPS, then HTTP, UDP, DHT and PEX deterministically.
        auto const entry = replacement.emplace(address, origin).first;
        auto rank = [](uint32_t bit) { return bit == 4 ? 0u : bit; };
        if (rank(origin) < rank(entry->second)) entry->second = origin;
        if (replacement.size() > maximum) return ITO_LT_ROSTER_FULL;
    }
    entries_ = std::move(replacement);
    return ITO_LT_OK;
}

lt::ip_filter Roster::addresses() const
{
    auto result = incoming_filter(listener_);
    for (auto const& entry : entries_)
        result.add_rule(entry.first.address(), entry.first.address(), 0);
    return result;
}

lt::port_filter Roster::ports() const
{
    lt::port_filter result;
    result.add_rule(0, UINT16_MAX, lt::port_filter::blocked);
    for (auto const& entry : entries_) result.add_rule(entry.first.port(), entry.first.port(), 0);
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
    for (auto const& entry : entries_) handle.connect_peer(entry.first, {}, {});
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
            if (ip.is_v6()) ++readback.ipv6;
            else if (!network::public_endpoint(ip.to_v4().to_uint(), 1024)) ++readback.local;
            if (!peer->is_outgoing()) {
                if (!listener_.port || session->get_ip_filter().access(ip) != 0) return false;
                ++readback.inbound;
                if (utp) ++readback.utp_in;
                continue;
            }
            if (utp) ++readback.utp_out;
            auto const found = entries_.find(peer->remote());
            if (found == entries_.end()) return false;
            if (found->second == 1) ++readback.http;
            else if (found->second == 2) ++readback.udp;
            else if (found->second == 4) ++readback.https;
            else if (found->second == 8) ++readback.dht;
            else if (found->second == 16) ++readback.pex;
            else if (found->second == 32) ++readback.multicast;
            else return false;
        }
        readback.candidates = static_cast<uint32_t>(entries_.size());
        auto const total = readback.http + readback.udp + readback.https + readback.dht + readback.pex
            + readback.multicast + readback.inbound;
        return total <= readback.transport.connections && total == uint32_t(session->num_connections());
    });
    auto result = inspect.get_future();
    lt::post(backend.get_context(), [task = std::move(inspect)]() mutable { task(); });
    if (!result.get()) throw std::runtime_error("unverified tracker routes");
}
}
