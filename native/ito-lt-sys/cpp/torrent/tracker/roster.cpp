// No socket can enter the count without matching its exact authorized
// pair and one approved origin. Audit queued connections on the I/O thread.
#include "roster.hpp"
#include "../../session/network.hpp"
#include <libtorrent/aux_/session_impl.hpp>
#include <libtorrent/peer_connection.hpp>
#include <libtorrent/torrent.hpp>
#include <future>

namespace ito::native::torrent::tracker {
bool eligible(ito_lt_endpoint peer)
{
    if (peer.port < 1024 || peer.port > UINT16_MAX) return false;
    uint32_t const ip = peer.address;
    if (ip == 0xc0000009 || ip == 0xc000000a) return true;
    // Boundaries are checked against the domain routing table in contracts.
    struct Prefix { uint32_t address; unsigned length; };
    constexpr Prefix denied[] = {
        {0x00000000, 8}, {0x0a000000, 8}, {0x64400000, 10}, {0x7f000000, 8},
        {0xa9fe0000, 16}, {0xac100000, 12}, {0xc0000000, 24}, {0xc0000200, 24},
        {0xc0586300, 24}, {0xc0a80000, 16}, {0xc6120000, 15}, {0xc6336400, 24},
        {0xcb007100, 24}, {0xe0000000, 4}, {0xf0000000, 4}
    };
    for (auto const& prefix : denied)
        if ((ip >> (32 - prefix.length)) == (prefix.address >> (32 - prefix.length))) return false;
    return true;
}

uint32_t Roster::append(uint32_t origin, ito_lt_endpoint const* peers, uint32_t count)
{
    // Repeated announcements from either authorized source charge one slot.
    // A policy change always drops the entire roster before reassigning it.
    if (!peers || !count || count > maximum || (origin != 1 && origin != 2)) return ITO_LT_INVALID;
    auto replacement = entries_;
    for (uint32_t i = 0; i < count; ++i) {
        if (!eligible(peers[i])) return ITO_LT_INVALID;
        lt::tcp::endpoint const address(lt::address_v4(peers[i].address), uint16_t(peers[i].port));
        replacement.emplace(address, origin);
        if (replacement.size() > maximum) return ITO_LT_ROSTER_FULL;
    }
    entries_ = std::move(replacement);
    return ITO_LT_OK;
}

lt::ip_filter Roster::addresses() const
{
    auto result = network::closed_filter();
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
                     ito_lt_route& readback) const
{
    if (backend.is_dht_running() || backend.ssl_listen_port()
        || backend.is_listening() || backend.listen_port()
        || backend.get_ip_filter().export_filter() != addresses().export_filter())
        throw std::runtime_error("unexpected session resources");
    auto const expected = ports();
    std::packaged_task<bool()> inspect([&, session = backend.native_handle()] {
        auto const torrent = handle.native_handle();
        if (!session || !torrent || session->num_torrents() != 1) return false;
        auto const& filter = session->get_port_filter();
        for (uint32_t port = 0; port <= UINT16_MAX; ++port)
            if (filter.access(uint16_t(port)) != expected.access(uint16_t(port))) return false;
        bool listener = false;
        session->for_each_listen_socket([&](auto const&) { listener = true; });
        if (listener) return false;
        for (auto const* peer : *torrent) {
            auto const found = entries_.find(peer->remote());
            if (found == entries_.end() || !peer->is_outgoing()
                || lt::aux::is_utp(peer->get_socket())) return false;
            if (found->second == 1) ++readback.http;
            else ++readback.udp;
        }
        readback.candidates = static_cast<uint32_t>(entries_.size());
        auto const total = readback.http + readback.udp;
        return total <= readback.transport.connections && total == uint32_t(session->num_connections());
    });
    auto result = inspect.get_future();
    lt::post(backend.get_context(), [task = std::move(inspect)]() mutable { task(); });
    if (!result.get()) throw std::runtime_error("unverified tracker routes");
}
}
