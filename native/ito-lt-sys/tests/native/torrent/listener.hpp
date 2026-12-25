// The OS can allocate a TCP port already held by an unrelated UDP socket.
// Exercise the pinned backend's independent UDP fallback deterministically.
#pragma once

#include "loopback.hpp"
#ifdef _WIN32
#include "../../../cpp/torrent/loopback/port.hpp"
#endif

namespace contract::torrent {
inline void a_busy_udp_port_cannot_change_the_approved_tcp_listener()
{
    using sp = lt::settings_pack;
    lt::io_context io;
    auto const local = lt::make_address("127.0.0.1");
    lt::udp::socket occupied(io);
    occupied.open(lt::udp::v4());
    lt::error_code error;
    // Only fixture setup may choose a new port. The session gets one attempt.
    for (int i = 0; i < 16; ++i) {
#ifdef _WIN32
        auto const candidate = ito::native::torrent::loopback::paired_port();
        lt::tcp::acceptor reserved(io, {local, candidate});
#else
        lt::tcp::acceptor reserved(io, {local, 0});
#endif
        occupied.bind({local, reserved.local_endpoint().port()}, error);
        if (!error) break;
    }
    verify(!error, "could not reserve the conflicting UDP port");
    auto const port = occupied.local_endpoint().port();
    ito::native::ManagedDisk disk;
    ito::native::torrent::PeerTransport network({1}, 1024, 1024);
    lt::session backend(network.settings(disk, 8));
    ito::native::network::verify_closed(backend);
    sp route;
    route.set_str(sp::listen_interfaces, "127.0.0.1:" + std::to_string(port));
    route.set_bool(sp::enable_incoming_tcp, true);
    route.set_int(sp::max_retry_port_bind, 0);
    route.set_bool(sp::listen_system_port_fallback, true);
    backend.apply_settings(std::move(route));
    verify(backend.listen_port() == port, "UDP conflict replaced TCP listener");
    verify(ito::native::network::isolated(backend.get_settings()), "enabled UDP transport");
    ito::native::network::verify_idle(backend, port);
    bool refused = false;
    try {
        auto const other = static_cast<unsigned short>(port == 1 ? 2 : 1);
        ito::native::network::verify_idle(backend, other);
    } catch (std::runtime_error const&) {
        refused = true;
    }
    verify(refused, "a different TCP port passed inspection");
}
}
