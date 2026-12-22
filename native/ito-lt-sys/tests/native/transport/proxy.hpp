// A disposable local proxy and an independent trap stand in for the two
// TCP endpoints. Neither can forward traffic or contact an external peer.
#pragma once

#include "../../../cpp/torrent/tracker/proxy.hpp"
#include "../../../cpp/session/network.hpp"
#include <libtorrent/aux_/session_impl.hpp>
#include <libtorrent/torrent.hpp>
#include <boost/asio/write.hpp>
#include <array>
#include <chrono>
#include <future>
#include <thread>

namespace contract::proxy_test {
namespace route = ito::native::torrent::tracker::proxy;
namespace network = ito::native::network;
using sp = lt::settings_pack;
using tcp = lt::tcp;
using clock = std::chrono::steady_clock;

inline void require(bool condition, char const* message)
{
    if (!condition) throw std::runtime_error(message);
}

template<class Check>
void wait(Check check, char const* message)
{
    auto const end = clock::now() + std::chrono::seconds(5);
    while (!check()) {
        require(clock::now() < end, message);
        std::this_thread::sleep_for(std::chrono::milliseconds(2));
    }
}

template<size_t N>
void receive(tcp::socket& socket, std::array<unsigned char, N> const& expected)
{
    std::array<unsigned char, N> incoming{};
    size_t cursor = 0;
    wait([&] {
        lt::error_code error;
        cursor += socket.read_some(boost::asio::buffer(incoming.data() + cursor, N - cursor), error);
        require(!error || error == boost::asio::error::would_block, "proxy read failed");
        return cursor == N;
    }, "proxy read timed out");
    require(incoming == expected, "unexpected proxy negotiation or destination");
}

inline void drift(sp settings, uint16_t port)
{
    bool rejected = false;
    try {
        auto invalid = settings;
        route::configure(invalid, 1023);
    } catch (std::invalid_argument const&) {
        rejected = true;
    }
    require(rejected, "privileged proxy accepted");
    require(route::matches(settings, port), "unverified SOCKS5 mode");
    require(!route::matches(settings, 0), "proxied settings accepted as direct");
    for (auto key : {sp::proxy_peer_connections, sp::proxy_tracker_connections,
            sp::proxy_hostnames, sp::proxy_send_host_in_connect, sp::socks5_udp_send_local_ep,
            sp::enable_dht, sp::enable_outgoing_tcp, sp::enable_incoming_tcp,
            sp::enable_incoming_utp, sp::enable_outgoing_utp, sp::enable_upnp, sp::enable_natpmp,
            sp::enable_lsd}) {
        auto altered = settings;
        altered.set_bool(key, !settings.get_bool(key));
        require(!route::matches(altered, port), "proxy transport drift accepted");
    }
    for (auto key : {sp::proxy_hostname, sp::proxy_username, sp::proxy_password,
                     sp::listen_interfaces, sp::dht_bootstrap_nodes, sp::outgoing_interfaces}) {
        auto altered = settings;
        altered.set_str(key, "isolated.invalid");
        require(!route::matches(altered, port), "proxy identity drift accepted");
    }
    settings.set_int(sp::proxy_type, sp::socks5_pw);
    require(!route::matches(settings, port), "proxy authentication drift accepted");
}

inline bool check_peer(lt::session& backend, lt::torrent_handle const& handle,
                       uint16_t first, uint16_t other)
{
    std::packaged_task<bool()> check([&] {
        auto const torrent = handle.native_handle();
        if (!torrent || backend.native_handle()->num_connections() != 1) return false;
        for (auto* peer : *torrent)
            return route::matches(*peer, first) && !route::matches(*peer, other)
                && !route::matches(*peer, 0);
        return false;
    });
    auto result = check.get_future();
    lt::post(backend.get_context(), [task = std::move(check)]() mutable { task(); });
    return result.get();
}

inline void tcp_only()
{
    lt::io_context io;
    auto const local = lt::address_v4::loopback();
    tcp::acceptor proxy(io, {local, 0}), trap(io, {local, 0});
    proxy.non_blocking(true);
    trap.non_blocking(true);
    auto const port = proxy.local_endpoint().port();
    auto const target = trap.local_endpoint();
    uint16_t const other = target.port();

    lt::session backend(lt::session_params(network::closed_settings(), {}));
    require(route::matches(backend.get_settings(), 0), "startup proxy drift");
    auto settings = network::closed_settings();
    settings.set_bool(sp::enable_outgoing_tcp, true);
    route::configure(settings, port);
    backend.apply_settings(settings);
    drift(backend.get_settings(), port);
    network::verify_idle(backend, 0);

    lt::add_torrent_params args;
    args.info_hashes = lt::info_hash_t(lt::sha1_hash("01234567890123456789"));
    args.save_path = ".";
    args.flags &= ~(lt::torrent_flags::paused | lt::torrent_flags::auto_managed);
    args.flags |= lt::torrent_flags::disable_dht | lt::torrent_flags::disable_lsd
                | lt::torrent_flags::disable_pex;
    auto handle = backend.add_torrent(std::move(args));
    handle.connect_peer(target, {}, {});

    tcp::socket client(io);
    wait([&] {
        lt::error_code error;
        proxy.accept(client, error);
        require(!error || error == boost::asio::error::would_block, "accept failed");
        return !error;
    }, "proxy connection missing");
    client.non_blocking(true);
    receive<3>(client, {5, 1, 0});
    boost::asio::write(client, boost::asio::buffer(std::array<unsigned char, 2>{5, 0}));
    receive<10>(client, {5, 1, 0, 1, 127, 0, 0, 1,
                         static_cast<unsigned char>(other >> 8), static_cast<unsigned char>(other)});
    require(check_peer(backend, handle, port, other), "physical proxy not verified");

    // A refused CONNECT may remove the peer but never switch it to direct TCP.
    std::array<unsigned char, 10> const denied{5, 5, 0, 1, 0, 0, 0, 0, 0, 0};
    boost::asio::write(client, boost::asio::buffer(denied));
    wait([&] { return handle.status().num_connections == 0; }, "denied proxy retained a connection");
    tcp::socket bypass(io);
    lt::error_code error;
    trap.accept(bypass, error);
    require(error == boost::asio::error::would_block, "direct fallback after SOCKS rejection");
    backend.remove_torrent(handle);
    route::configure(settings, 0);
    settings.set_bool(sp::enable_outgoing_tcp, false);
    backend.apply_settings(settings);
    require(route::matches(backend.get_settings(), 0), "proxy not withdrawn");
    network::verify_idle(backend, 0);
}
}
