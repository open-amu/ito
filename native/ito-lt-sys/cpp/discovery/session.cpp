// Start with the DHT disabled. Resolve no names. Only after the UDP-only
// socket and both filters have been observed may the bootstrap begin.
#include "session.hpp"
#include "../session/offline.hpp"
#include "../session/endpoint.hpp"
#include <libtorrent/aux_/session_impl.hpp>
#include <libtorrent/enum_net.hpp>
#include <algorithm>
#include <future>

namespace ito::native::discovery {
using sp = lt::settings_pack;
namespace {
lt::ip_filter addresses(lt::address const& local)
{
    auto filter = network::closed_filter();
    network::allow_global(filter, local.is_v6());
    return filter;
}

std::string interface_spec(lt::address const& local)
{
    return local.is_v6() ? "[" + local.to_string() + "]:0" : local.to_string() + ":0";
}

// A successful bind alone may admit a broadcast or a nonlocal address.
// A previously assigned address may also outlive its interface on a socket.
bool assigned(lt::session& backend, lt::address const& local)
{
    lt::error_code ec;
    auto const devices = lt::enum_net_interfaces(backend.get_context(), ec);
    return !ec && std::any_of(devices.begin(), devices.end(), [&](auto const& device) {
        return (device.flags & lt::if_flags::up) && device.preferred && device.interface_address == local;
    });
}

lt::session_params settings(lt::address const& local, Nodes const& nodes, bool read_only)
{
    auto params = offline_settings(256);
    auto& cfg = params.settings;
    cfg.set_str(sp::listen_interfaces, interface_spec(local));
    cfg.set_int(sp::alert_mask, lt::alert_category::dht | lt::alert_category::dht_operation | lt::alert_category::error
                | lt::alert_category::status);
    cfg.set_bool(sp::dht_read_only, read_only);
    cfg.set_bool(sp::dht_privacy_lookups, false);
    cfg.set_int(sp::dht_upload_rate_limit, 8192);
    cfg.set_int(sp::dht_search_branching, 3);
    cfg.set_int(sp::dht_max_peers_reply, ITO_DHT_PEERS);
    cfg.set_int(sp::dht_max_torrents, 128);
    cfg.set_int(sp::dht_max_peers, 64);
    cfg.set_int(sp::dht_max_dht_items, 64);
    params.ip_filter = addresses(local);
    if (local.is_v6()) params.dht_state.nodes6 = nodes;
    else params.dht_state.nodes = nodes;
    return params;
}
}

Session::Session(uint32_t mode, lt::address const& local, Nodes const& nodes)
    : local_(local), grants_(mode),
      backend_(std::make_unique<lt::session>(settings(local, nodes, mode != ITO_DHT_NODE)))
{
    lt::port_filter ports;
    ports.add_rule(0, 1023, lt::port_filter::blocked);
    backend_->set_port_filter(ports);
    inspect(false);
    sp on;
    on.set_bool(sp::enable_dht, true);
    backend_->apply_settings(on);
    inspect(true);
}

void Session::inspect(bool active)
{
    auto settings = backend_->get_settings();
    auto const enabled = settings.get_bool(sp::enable_dht);
    settings.set_bool(sp::enable_dht, false);
    if (!assigned(*backend_, local_) || !network::isolated(settings)
        || enabled != active || backend_->is_dht_running() != active
        || settings.get_bool(sp::dht_privacy_lookups)
        || settings.get_bool(sp::dht_read_only) != (grants_.mode() != ITO_DHT_NODE)
        || settings.get_bool(sp::enable_incoming_tcp)
        || settings.get_bool(sp::enable_outgoing_tcp) || backend_->listen_port() || backend_->ssl_listen_port()
        || settings.get_str(sp::listen_interfaces) != interface_spec(local_)
        || backend_->get_ip_filter().export_filter() != addresses(local_).export_filter())
        throw std::runtime_error("unexpected discovery settings");

    std::packaged_task<ito_dht_status()> inspect([this, session = backend_->native_handle(), active] {
        if (!session || session->num_torrents() || session->num_connections())
            throw std::runtime_error("discovery owns a torrent");
        auto const& ports = session->get_port_filter();
        for (uint32_t port = 0; port <= UINT16_MAX; ++port)
            if (bool(ports.access(uint16_t(port))) != (port < 1024))
                throw std::runtime_error("unexpected discovery port grant");
        uint16_t port = 0;
        session->for_each_listen_socket([&](auto const& handle) {
            auto const* socket = handle.get();
            if (!socket || port || socket->sock || !socket->udp_sock || socket->natpmp_mapper
                || socket->upnp_mapper || socket->lsd)
                throw std::runtime_error("unexpected discovery listener");
            lt::error_code ec;
            auto const udp = socket->udp_sock->sock.local_endpoint(ec);
            port = udp.port();
            if (ec || udp.address() != local_ || port < 1024
                || port != socket->udp_sock->sock.local_port())
                throw std::runtime_error("unexpected discovery endpoint");
        });
        if (!port || (last_.port && last_.port != port))
            throw std::runtime_error("missing or changed discovery endpoint");
        lt::aux::session_interface& interface = *session;
        auto& counters = interface.stats_counters();
        return ito_dht_status{uint64_t(counters[lt::counters::dht_messages_out]),
                              uint64_t(counters[lt::counters::dht_messages_out_dropped])
                                  + uint64_t(counters[lt::counters::dht_messages_in_dropped]),
                              active, grants_.mode(), port, 0, last_.bootstrapped, 0};
    });
    auto result = inspect.get_future();
    lt::post(backend_->get_context(), [task = std::move(inspect)]() mutable { task(); });
    last_ = result.get();
}
}
