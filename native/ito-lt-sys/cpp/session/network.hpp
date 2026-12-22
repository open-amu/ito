// A fresh session may not publish a handle or activate a transport until
// the worker reports the closed policy and the physical resources agree.
#pragma once

#include <libtorrent/session.hpp>
#include <stdexcept>

namespace ito::native::network {
using sp = lt::settings_pack;

inline constexpr auto disabled = {
    sp::enable_dht, sp::enable_lsd, sp::enable_upnp, sp::enable_natpmp,
    sp::enable_ip_notifier, sp::enable_incoming_utp, sp::enable_outgoing_utp,
    sp::allow_idna, sp::proxy_hostnames
};
inline constexpr auto required = {
    sp::apply_ip_filter_to_trackers, sp::ssrf_mitigation, sp::no_connect_privileged_ports
};

inline lt::settings_pack closed_settings()
{
    sp settings;
    for (auto key : disabled) settings.set_bool(key, false);
    for (auto key : required) settings.set_bool(key, true);
    settings.set_bool(sp::enable_incoming_tcp, false);
    settings.set_bool(sp::enable_outgoing_tcp, false);
    settings.set_str(sp::listen_interfaces, "");
    settings.set_str(sp::outgoing_interfaces, "");
    settings.set_str(sp::dht_bootstrap_nodes, "");
    settings.set_int(sp::proxy_type, sp::none);
    settings.set_str(sp::proxy_hostname, "");
    return settings;
}

inline lt::ip_filter closed_filter()
{
    lt::ip_filter filter;
    filter.add_rule(lt::make_address("0.0.0.0"), lt::make_address("255.255.255.255"),
                    lt::ip_filter::blocked);
    filter.add_rule(lt::make_address("::"), lt::make_address("ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
                    lt::ip_filter::blocked);
    return filter;
}

// These restrictions also apply to the explicit loopback fixture.
inline bool isolated(sp const& actual, bool proxy = false, bool utp = false)
{
    for (auto key : disabled)
        if (actual.get_bool(key) != (utp && (key == sp::enable_incoming_utp
                || key == sp::enable_outgoing_utp))) return false;
    for (auto key : required)
        if (!actual.get_bool(key)) return false;
    return actual.get_str(sp::dht_bootstrap_nodes).empty()
        && actual.get_int(sp::proxy_type) == (proxy ? sp::socks5 : sp::none)
        && actual.get_str(sp::proxy_hostname) == (proxy ? "127.0.0.1" : "");
}

// A loaded transport admits no peer, pending connection, listener or port.
void verify_empty_transport(lt::session& backend);

// Only called during startup, before admitting any torrent or peer.
void verify_idle(lt::session& backend, unsigned short loopback_port);

inline void verify_closed(lt::session& backend)
{
    auto const actual = backend.get_settings();
    if (!isolated(actual) || actual.get_bool(sp::enable_incoming_tcp)
        || actual.get_bool(sp::enable_outgoing_tcp) || !actual.get_str(sp::listen_interfaces).empty()
        || !actual.get_str(sp::outgoing_interfaces).empty()
        || backend.get_ip_filter().export_filter() != closed_filter().export_filter())
        throw std::runtime_error("unverified closed network");
    verify_idle(backend, 0);
}
}
