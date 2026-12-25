// Reuse must fail against each live owner and succeed on the same endpoint
// after withdrawal. A reserved port or a failed socket option proves nothing.
#pragma once

#include "../../../cpp/discovery/session.hpp"
#include "../../../cpp/torrent/loopback/port.hpp"
#include <boost/asio/socket_base.hpp>
#include <cstdint>
#include <stdexcept>
#include <string>

namespace contract::listener_test::exclusive {
enum class Owner { live, closed };

template<class Socket>
void probe(lt::io_context& io, typename Socket::endpoint_type const& endpoint,
           Owner owner, char const* protocol)
{
    Socket contender(io, endpoint.protocol());
    boost::asio::socket_base::reuse_address reuse(true);
    contender.set_option(reuse);
    boost::asio::socket_base::reuse_address actual;
    contender.get_option(actual);
    if (!actual.value()) throw std::runtime_error("contender lacks SO_REUSEADDR");
    lt::error_code error;
    contender.bind(endpoint, error);
    if (owner == Owner::live && ito::native::torrent::loopback::port_busy(error)) return;
    if (error) throw boost::system::system_error(error, protocol);
    if (owner == Owner::live)
        throw std::runtime_error(std::string(protocol) + " listener did not exclude reuse");
    if (contender.local_endpoint() != endpoint)
        throw std::runtime_error(std::string(protocol) + " rebound a different endpoint");
}

inline void transfer(lt::io_context& io, lt::address const& local, uint16_t port, Owner owner)
{
    probe<lt::tcp::acceptor>(io, {local, port}, owner, "TCP");
    probe<lt::udp::socket>(io, {local, port}, owner, "uTP");
}

inline uint16_t observed_port(ito::native::discovery::Session& session)
{
    ito_dht_status status{};
    if (session.status(status) != ITO_LT_OK || !status.running || !status.read_only || status.lost
        || status.sent || status.dropped || status.port < 1024 || status.port > UINT16_MAX)
        throw std::runtime_error("expected an idle read-only DHT listener");
    return static_cast<uint16_t>(status.port);
}

inline void discovery(lt::io_context& io, lt::address const& local, uint16_t transfer_port)
{
    uint16_t port = 0;
    {
        // The internal owner accepts a test-only loopback address. Its closed
        // settings clear bootstrap defaults, and the explicit node list is empty.
        ito::native::discovery::Session session(true, local, {});
        port = observed_port(session);
        if (port == transfer_port) throw std::runtime_error("DHT shared the uTP endpoint");
        probe<lt::udp::socket>(io, {local, port}, Owner::live, "DHT");
        if (observed_port(session) != port) throw std::runtime_error("DHT listener moved");
    }
    probe<lt::udp::socket>(io, {local, port}, Owner::closed, "DHT");
}

template<class Close>
void verify(lt::session& backend, uint16_t port, Close close)
{
    using sp = lt::settings_pack;
    auto const settings = backend.get_settings();
    if (!port || !backend.is_listening() || backend.listen_port() != port
        || !settings.get_bool(sp::enable_incoming_tcp) || !settings.get_bool(sp::enable_incoming_utp))
        throw std::runtime_error("expected active TCP and uTP listeners");
    lt::io_context io;
    lt::address const loopback[] = {lt::address_v4::loopback(), lt::address_v6::loopback()};
    for (auto const& local : loopback) {
        transfer(io, local, port, Owner::live);
        discovery(io, local, port);
    }
    close();
    for (auto const& local : loopback) transfer(io, local, port, Owner::closed);
}
}
