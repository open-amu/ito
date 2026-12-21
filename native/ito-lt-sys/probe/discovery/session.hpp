// A fixture grant is one address and one port. Bootstrap state, the
// address filter and the port filter are installed before starting DHT.
#pragma once

#include "readback.hpp"
#include "../../cpp/session/offline.hpp"

namespace ito::discovery {
using sp = lt::settings_pack;

inline lt::session_params local(bool transfer, bool dual = false)
{
    auto params = native::offline_settings(256);
    auto& settings = params.settings;
    settings.set_str(sp::listen_interfaces, dual ? "127.0.0.1:0,[::1]:0" : "127.0.0.1:0");
    settings.set_int(sp::alert_mask, lt::alert_category::dht | lt::alert_category::dht_operation
                     | lt::alert_category::error | lt::alert_category::status);
    settings.set_bool(sp::enable_incoming_tcp, transfer);
    settings.set_bool(sp::apply_ip_filter_to_trackers, true);
    settings.set_bool(sp::ssrf_mitigation, true);
    settings.set_bool(sp::no_connect_privileged_ports, true);
    settings.set_bool(sp::allow_idna, false);
    settings.set_bool(sp::proxy_hostnames, false);
    return params;
}

inline void open(lt::session& session, std::initializer_list<Node const*> nodes)
{
    require(!session.is_dht_running(), "unexpected startup DHT");
    lt::port_filter ports;
    ports.add_rule(0, UINT16_MAX, lt::port_filter::blocked);
    for (auto* node : nodes) {
        auto const port = node->endpoint().port();
        ports.add_rule(port, port, 0);
    }
    session.set_port_filter(ports);
    lt::settings_pack settings;
    settings.set_bool(sp::enable_dht, true);
    session.apply_settings(settings);
    auto const observed = session.get_settings();
    require(observed.get_str(sp::dht_bootstrap_nodes).empty() && session.is_dht_running()
                && session.get_torrents().empty(), "unexpected discovery capabilities");
    for (auto key : {sp::enable_incoming_tcp, sp::enable_outgoing_tcp, sp::enable_incoming_utp,
                     sp::enable_outgoing_utp, sp::enable_lsd, sp::enable_upnp, sp::enable_natpmp,
                     sp::allow_idna, sp::proxy_hostnames})
        require(!observed.get_bool(key), "unexpected discovery transport or mapping");
    for (auto key : {sp::apply_ip_filter_to_trackers, sp::ssrf_mitigation,
                     sp::no_connect_privileged_ports})
        require(observed.get_bool(key), "missing discovery restriction");
}

inline void close(lt::session& session)
{
    sp off;
    off.set_bool(sp::enable_dht, false);
    off.set_str(sp::listen_interfaces, "");
    session.apply_settings(off);
    require(!session.is_dht_running() && !session.is_listening()
                && session.get_torrents().empty(), "discovery did not stop");
}

// Verify both configurations with a real bind or handshake. The original
// build creates TCP even when incoming connections will later be refused.
inline void listener(lt::session& session, Node const& node)
{
    lt::io_context io;
    auto const local_ip = node.endpoint().address();
#ifdef ITO_DISCOVERY_UDP_ONLY
    require(session.listen_port() == 0, "TCP listener still reported");
    lt::tcp::acceptor proof(io, {local_ip, node.source_port()});
#else
    require(session.listen_port() != 0, "missing control TCP listener");
    lt::tcp::socket proof(io);
    proof.connect({local_ip, session.listen_port()});
#endif
    proof.close();
}
}
