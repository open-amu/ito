// Test policy inputs without binding them. Exercise actual acceptors
// and conflicting ports only on the two loopback interfaces.
#pragma once

#include "../../../cpp/session/network.hpp"
#include "../../../cpp/torrent/tracker/listener.hpp"
#ifdef _WIN32
#include "adapters.hpp"
#include "exclusive.hpp"
#include "../../../cpp/torrent/loopback/port.hpp"
#endif

namespace contract::listener_test {
using ito::native::torrent::tracker::Listener;
using sp = lt::settings_pack;

inline void require(bool ok, char const* reason)
{
    if (!ok) throw std::runtime_error(reason);
}

inline void addresses()
{
    require(Listener{}.valid(), "disabled listener invalid");
    for (auto address : {0x0a000001u, 0xac100001u, 0xac1ffffeu, 0xc0a80001u, 0x0b000001u})
        require(Listener{address, 1024}.valid() && Listener{address, UINT16_MAX}.valid()
            && !Listener{address, 1023}.valid() && !Listener{address, 0}.valid(), "listener port range");
    for (auto address : {0u, 0x64400001u, 0x7f000001u, 0xc0000201u, 0xa9fe0001u, 0xe0000001u})
        require(!Listener{address, 1234}.valid(), "unexpected IPv4 listener");
    require(!Listener{0, 0, true}.valid(), "uTP without a listener");

    Listener dual{0xc0a80305, 51415, true};
    for (auto source : {"::1", "::ffff:11.0.0.1", "2001:db8::1", "2002::1", "2001::1",
                        "3fff:fff::1", "fc00::1", "ff02::1", "fe80::1", "2001:1::4", "2001:4:113::"}) {
        dual.ipv6 = lt::make_address(source).to_v6().to_bytes();
        require(!dual.valid(), "unexpected IPv6 listener");
    }
    for (auto source : {"2001:1::3", "2001:4:112::", "2001:20::1", "2001:3f::1", "2001:abcd::1"}) {
        dual.ipv6 = lt::make_address(source).to_v6().to_bytes();
        require(dual.valid(), "eligible IPv6 listener rejected");
    }
    auto settings = ito::native::network::closed_settings();
    dual.configure(settings);
    require(dual.matches(settings) && settings.get_str(sp::listen_interfaces)
        == "192.168.3.5:51415,[2001:abcd::1]:51415", "incorrect dual-stack request");
    auto only6 = dual;
    only6.address = 0;
    auto ipv6_settings = ito::native::network::closed_settings();
    only6.configure(ipv6_settings);
    require(only6.matches(ipv6_settings) && !dual.matches(ipv6_settings)
        && ipv6_settings.get_str(sp::listen_interfaces) == "[2001:abcd::1]:51415",
        "IPv6-only request installed an IPv4 wildcard");
    for (auto key : {sp::enable_incoming_tcp, sp::enable_incoming_utp, sp::enable_outgoing_utp,
                     sp::listen_system_port_fallback, sp::enable_dht, sp::enable_lsd, sp::enable_ip_notifier,
                     sp::enable_upnp, sp::enable_natpmp}) {
        auto drift = settings;
        drift.set_bool(key, !drift.get_bool(key));
        require(!dual.matches(drift), "listener setting drift accepted");
    }
    auto drift = settings;
    drift.set_int(sp::max_retry_port_bind, 1);
    require(!dual.matches(drift), "retry changed listener port");
    drift = settings;
    drift.set_str(sp::listen_interfaces, "0.0.0.0:51415");
    require(!dual.matches(drift), "wildcard listener accepted");
    settings.set_int(sp::proxy_type, sp::socks5);
    require(!dual.matches(settings), "proxy and listener active");
    bool rejected = false;
    try {
        dual.configure(settings);
    } catch (std::invalid_argument const&) {
        rejected = true;
    }
    require(rejected, "proxy and listener configured together");
}

enum class Bindings { closed, ipv4, ipv6, dual };

inline bool sockets(lt::session& backend, uint16_t port, Bindings expected)
{
    auto const v4 = expected == Bindings::ipv4 || expected == Bindings::dual
        ? lt::address_v4::loopback() : lt::address_v4{};
    auto const v6 = expected == Bindings::ipv6 || expected == Bindings::dual
        ? lt::address_v6::loopback() : lt::address_v6{};
    std::packaged_task<bool()> check([session = backend.native_handle(), v4, v6, port] {
        return ito::native::torrent::tracker::listener::sockets(*session, v4, v6, port);
    });
    auto result = check.get_future();
    lt::post(backend.get_context(), [task = std::move(check)]() mutable { task(); });
    return result.get();
}

inline void run()
{
    addresses();
#ifdef _WIN32
    adapter_assignments();
#endif
    lt::io_context io;
    auto const local = lt::address_v4::loopback();
    auto const v6 = lt::address_v6::loopback();
    // Reserve all four ports before touching the session. Only fixture
    // setup may choose a different port on conflict.
    lt::tcp::acceptor tcp(io), tcp6(io);
    lt::udp::socket udp(io), udp6(io);
    uint16_t port = 0;
    for (int tries = 0; tries < 16; ++tries) {
        try {
#ifdef _WIN32
            auto const candidate = ito::native::torrent::loopback::paired_port();
            tcp = lt::tcp::acceptor(io, {local, candidate});
#else
            tcp = lt::tcp::acceptor(io, {local, 0});
            auto const candidate = tcp.local_endpoint().port();
#endif
            udp = lt::udp::socket(io, {local, candidate});
            tcp6 = lt::tcp::acceptor(io, {v6, candidate});
            udp6 = lt::udp::socket(io, {v6, candidate});
            port = candidate;
            break;
        } catch (boost::system::system_error const& failure) {
#ifdef _WIN32
            if (!ito::native::torrent::loopback::port_busy(failure.code())) throw;
#else
            if (failure.code() != boost::asio::error::address_in_use) throw;
#endif
        }
    }
    require(port != 0, "no local test port");
    auto settings = ito::native::network::closed_settings();
    Listener{}.configure(settings);
    lt::session backend(lt::session_params(settings, {}));
    auto close = [&] {
        Listener{}.configure(settings);
        backend.apply_settings(settings);
        Listener{}.verify(backend);
    };
    auto open = [&](Bindings request, bool utp) {
        Listener{0xc0a80305, port, utp}.configure(settings);
        auto const suffix = ":" + std::to_string(port);
        // The managed policy cannot bind loopback. Override only the
        // addresses in this private session to exercise the socket audit.
        auto const loopback4 = "127.0.0.1" + suffix;
        auto const loopback6 = "[::1]" + suffix;
        auto const endpoints = request == Bindings::dual ? loopback4 + "," + loopback6
            : request == Bindings::ipv4 ? loopback4 : loopback6;
        settings.set_str(sp::listen_interfaces, endpoints);
        backend.apply_settings(settings);
        auto const actual = backend.get_settings();
        require(actual.get_bool(sp::enable_incoming_utp) == utp
            && actual.get_bool(sp::enable_outgoing_utp) == utp, "uTP drift");
    };

    open(Bindings::ipv4, false);
    require(sockets(backend, 0, Bindings::closed), "busy TCP port triggered fallback");
    close();
    tcp.close();
    open(Bindings::ipv4, true);
    require(sockets(backend, 0, Bindings::closed), "busy UDP port triggered fallback");
    close();
    udp.close();
    open(Bindings::ipv4, false);
    require(sockets(backend, port, Bindings::ipv4) && !sockets(backend, port, Bindings::dual)
        && !sockets(backend, port == 1024 ? 1025 : 1024, Bindings::ipv4), "inexact IPv4 listener");
    open(Bindings::dual, true);
    require(!sockets(backend, port, Bindings::dual), "partial dual-stack accepted");
    close();
    tcp6.close();
    udp6.close();
    open(Bindings::ipv6, false);
    require(sockets(backend, port, Bindings::ipv6) && !sockets(backend, port, Bindings::ipv4)
        && !sockets(backend, port, Bindings::dual), "IPv6-only resource mismatch");
    close();
    open(Bindings::dual, true);
    require(sockets(backend, port, Bindings::dual) && !sockets(backend, port, Bindings::ipv4),
        "dual-stack resource mismatch");
#ifdef _WIN32
    exclusive::verify(backend, port, close);
#else
    close();
#endif
    tcp = lt::tcp::acceptor(io, {local, port});
    udp = lt::udp::socket(io, {local, port});
    tcp6 = lt::tcp::acceptor(io, {v6, port});
    udp6 = lt::udp::socket(io, {v6, port});
}
}
