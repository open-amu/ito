// Inspect physical resources on the pinned session thread before publication.
#include "network.hpp"
#include <libtorrent/aux_/session_impl.hpp>
#include <future>

namespace ito::native::network {
namespace {
// In the pinned libtorrent each listener owns its NAT mappers and both
// mapping tables. The loopback TCP fixture may have a paired UDP socket.
bool matches(lt::aux::listen_socket_t const& socket, unsigned short port)
{
    if (!socket.sock || socket.natpmp_mapper || socket.upnp_mapper || socket.lsd) return false;
    for (auto const* mappings : {&socket.tcp_port_mapping, &socket.udp_port_mapping})
        for (auto const& entry : *mappings)
            if (entry.mapping != lt::port_mapping_t{-1} || entry.port) return false;

    auto const local = lt::make_address("127.0.0.1");
    lt::error_code ec;
    if (socket.sock->local_endpoint(ec) != lt::tcp::endpoint(local, port) || ec) return false;
    if (!socket.udp_sock) return true;

    // The OS selects the TCP port independently of UDP. The pinned
    // backend can bind its companion socket on another port when the
    // first choice is busy, even with both uTP directions disabled.
    auto const udp = socket.udp_sock->sock.local_endpoint(ec);
    return !ec && udp.address() == local && udp.port() != 0
        && udp.port() == socket.udp_sock->sock.local_port();
}
}

static void verify_resources(lt::session& backend, unsigned short loopback_port, bool loaded)
{
    if (backend.is_dht_running() || backend.ssl_listen_port()
        || backend.is_listening() != (loopback_port != 0) || backend.listen_port() != loopback_port)
        throw std::runtime_error("unexpected network activity");

    // The public session API omits pending peers and mapper ownership.
    // Keep this version-specific read on the network thread. No borrowed
    // socket or connection object survives the synchronous inspection fence.
    std::packaged_task<bool()> inspect([session = backend.native_handle(), loopback_port, loaded] {
        if (!session || session->num_connections() || session->num_torrents() != int(loaded)) return false;
        if (loaded) {
            // The pinned port_filter has no export method. Check every port,
            // including interior exceptions, without yielding the worker.
            auto const& ports = session->get_port_filter();
            for (uint32_t port = 0; port <= UINT16_MAX; ++port)
                if (ports.access(static_cast<uint16_t>(port)) != lt::port_filter::blocked) return false;
        }
        unsigned count = 0;
        bool valid = true;
        session->for_each_listen_socket([&](lt::aux::listen_socket_handle const& listener) {
            ++count;
            auto const* socket = listener.get();
            valid = valid && loopback_port && socket && matches(*socket, loopback_port);
        });
        return valid && count == (loopback_port ? 1u : 0u);
    });
    auto result = inspect.get_future();
    lt::post(backend.get_context(), [task = std::move(inspect)]() mutable { task(); });
    if (!result.get()) throw std::runtime_error("unverified session sockets");
}

void verify_idle(lt::session& backend, unsigned short loopback_port)
{
    verify_resources(backend, loopback_port, false);
}

void verify_empty_transport(lt::session& backend)
{
    verify_resources(backend, 0, true);
}
}
