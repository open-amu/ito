// Windows assigns ephemeral TCP ports without consulting UDP exclusions.
// Only a local test session may select a port before it grants its route.
#pragma once

#include <libtorrent/settings_pack.hpp>
#include <boost/asio/ip/tcp.hpp>
#include <boost/asio/ip/udp.hpp>
#include <stdexcept>
#include <string>

namespace ito::native::torrent::loopback {
inline bool port_busy(boost::system::error_code error)
{
    return error == boost::asio::error::address_in_use || error == boost::asio::error::access_denied;
}

// The two temporary sockets own only their local bindings. Neither listens
// or sends. Both close before libtorrent gets one attempt at the exact pair.
inline unsigned short paired_port()
{
    using namespace boost::asio::ip;
    boost::asio::io_context context;
    auto const local = address_v4::loopback();
    // Windows can reserve hundreds of consecutive ports for one protocol.
    // Only test OS-assigned candidates and bound the work even on exhaustion.
    for (int attempt = 0; attempt < 1024; ++attempt) {
        udp::socket datagram(context, {local, 0});
        auto const port = datagram.local_endpoint().port();
        tcp::acceptor stream(context, tcp::v4());
        boost::system::error_code error;
        stream.bind({local, port}, error);
        if (!error) return port;
        if (!port_busy(error)) throw boost::system::system_error(error);
    }
    throw std::runtime_error("no paired loopback port available");
}

inline std::string listener(lt::settings_pack& settings)
{
    using sp = lt::settings_pack;
    settings.set_int(sp::max_retry_port_bind, 0);
    settings.set_bool(sp::listen_system_port_fallback, false);
    return "127.0.0.1:" + std::to_string(paired_port());
}
}
